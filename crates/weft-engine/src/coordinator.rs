use std::fmt;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use weft_compiler::program::{ComponentId, ElementViewNode};
use weft_compiler::ExecutableProgram;
use weft_layout::{Rect, Size};
use weft_render::{should_redraw_after_occlusion, Color, DisplayList, FontWeight, FrameStatus};

use crate::frame::{
    hit_test_button, normalize_displayed_line_borrowed, path_of, prepare_frame_dyn, record_at,
    CommittedNode, CommittedScrollView, CompositionState, EditState, FocusEntry, FocusKind,
    FrameStage, HitButton, ImePreedit, NodeRecord, OccurrenceId, PrepareHost, ScrollOffsetMap,
    DEFAULT_MAX_FRAME_TEXT_BYTES,
};
use crate::host::{HostEvent, HostEventQueue, HostWrite, RuntimeError, RuntimeErrorSink};
#[cfg(test)]
use crate::input::FakeTextQuery;
use crate::input::{
    byte_to_scalar, scalar_to_byte, validate_preedit_cursor, ImeEvent, Key, KeyOutcome, KeyPress,
    PointerCursor, TextQuery, WheelDelta, MAX_IME_PREEDIT_BYTES,
};
use crate::live::LiveComponent;
use crate::reload::{ReloadUpdate, Revision};
use crate::value::{SharedStr, Value, DEFAULT_MAX_INTERPOLATED_STRING_BYTES};

/// Logical pixels scrolled per line-delta unit (RFC 0011 ScrollView).
const WHEEL_PIXELS_PER_LINE: f64 = 48.0;

#[derive(Debug, Default)]
pub(crate) struct PointerState {
    pub(crate) physical_pos: Option<(f64, f64)>,
    pub(crate) cursor_pos: Option<(f32, f32)>,
    pub(crate) hovered_button: Option<OccurrenceId>,
    pub(crate) pressed_button: Option<OccurrenceId>,
}

impl PointerState {
    fn logical_position(&self, scale_factor: f64) -> Option<(f32, f32)> {
        self.physical_pos
            .map(|(x, y)| ((x / scale_factor) as f32, (y / scale_factor) as f32))
    }

    pub(crate) fn clear(&mut self) -> bool {
        self.physical_pos = None;
        self.cursor_pos = None;
        let had_hover = self.hovered_button.take().is_some();
        let had_press = self.pressed_button.take().is_some();
        had_hover || had_press
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderStepOutcome {
    Continue { needs_redraw: bool },
    ExitWithError,
}

/// Post-cancellation IME drain state owned by [`FrameCoordinator`] apart from focus and
/// [`EditState`], so it survives focus changes, edit-state teardown, and committed reloads
/// (RFC 0011 IME).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ImeDrainState {
    pub(crate) active: bool,
    pub(crate) saw_enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RefreshOutcome {
    changed: bool,
    canceled_composition: bool,
}

struct FrameSubmission {
    list: DisplayList,
    background: Color,
    buttons: Vec<HitButton>,
    focus_order: Vec<FocusEntry>,
    staged_focus: Option<usize>,
    staged_edit_state: Option<EditState>,
    staged_cancel_composition: bool,
    staged_cursor_area: Option<Rect>,
    scroll_views: Vec<CommittedScrollView>,
    scroll_offsets: ScrollOffsetMap,
    nodes: Vec<NodeRecord>,
    replacement: Option<(LiveComponent, Option<OccurrenceId>)>,
}

#[derive(Default)]
pub struct AppExit {
    pub(crate) first_error: Option<String>,
}

impl AppExit {
    pub fn record(&mut self, error: String) {
        self.first_error.get_or_insert(error);
    }

    pub fn finish(self, event_loop: Result<(), impl fmt::Display>) -> Result<(), String> {
        match self.first_error {
            Some(error) => Err(error),
            None => event_loop.map_err(|e| format!("event loop exited with error: {e}")),
        }
    }
}

/// Headless-testable coordinator ensuring atomic candidate-frame commit (matching the last
/// successfully submitted frame on `FrameStatus::Rendered`, as native `wgpu::Queue::present`
/// does not surface present-time compositor `Outdated`/`Lost` outcomes while the device remains
/// healthy), first-frame error exit, reverse draw-order hit testing, DPI-synchronized pointer
/// coordinates, and occlusion tracking.
pub struct FrameCoordinator {
    pub(crate) component: LiveComponent,
    /// Monotonically increasing reload generation counter included in every [`OccurrenceId`].
    pub(crate) generation: u64,
    pub(crate) entry: Option<PathBuf>,
    pub(crate) pending: Option<Revision>,
    pub(crate) hit_buttons: Vec<HitButton>,
    pub(crate) focus_order: Vec<FocusEntry>,
    pub(crate) focus: Option<OccurrenceId>,
    pub(crate) edit_state: Option<EditState>,
    pub(crate) ime_drain: ImeDrainState,
    pub(crate) ime_end_requested: bool,
    pub(crate) ime_cursor_area: Option<Rect>,
    pub(crate) scroll_views: Vec<CommittedScrollView>,
    pub(crate) scroll_offsets: ScrollOffsetMap,
    pub(crate) pending_scroll_into_view: Option<OccurrenceId>,
    pub(crate) pointer: PointerState,
    /// Scale factor that was atomically committed alongside `hit_buttons` on the last
    /// `FrameStatus::Rendered` submission.
    pub(crate) committed_scale_factor: f64,
    /// Latest window scale factor observed from any render, pointer, or DPI event.
    pub(crate) window_scale_factor: f64,
    pub(crate) max_frame_text_bytes: usize,
    has_presented_frame: bool,
    submitted_frame_seq: u64,
    pub(crate) occluded: bool,
    pub(crate) exit: AppExit,
    pub(crate) host_events: HostEventQueue,
    /// Set by [`Self::retain_nodes`].
    retain_nodes: bool,
    /// The elements of the last submitted frame, in preorder.
    pub(crate) committed_nodes: Vec<NodeRecord>,
}

impl FrameCoordinator {
    pub fn new(component: LiveComponent) -> Self {
        Self::with_frame_text_budget(component, DEFAULT_MAX_FRAME_TEXT_BYTES)
    }

    pub(crate) fn with_frame_text_budget(
        component: LiveComponent,
        max_frame_text_bytes: usize,
    ) -> Self {
        Self {
            component,
            generation: 0,
            entry: None,
            pending: None,
            hit_buttons: Vec::new(),
            focus_order: Vec::new(),
            focus: None,
            edit_state: None,
            ime_drain: ImeDrainState::default(),
            ime_end_requested: false,
            ime_cursor_area: None,
            scroll_views: Vec::new(),
            scroll_offsets: ScrollOffsetMap::new(),
            pending_scroll_into_view: None,
            pointer: PointerState::default(),
            committed_scale_factor: 1.0,
            window_scale_factor: 1.0,
            max_frame_text_bytes,
            has_presented_frame: false,
            submitted_frame_seq: 0,
            occluded: false,
            exit: AppExit::default(),
            host_events: HostEventQueue::new(),
            retain_nodes: false,
            committed_nodes: Vec::new(),
        }
    }

    fn focused_text_input_index(&self) -> Option<usize> {
        let focused_occ = self.focus.as_ref()?;
        let idx = self
            .focus_order
            .iter()
            .position(|entry| &entry.occurrence == focused_occ)?;
        (self.focus_order[idx].kind == FocusKind::TextInput).then_some(idx)
    }

    /// Whether the host should allow IME input: exactly while a `TextInput` has focus (RFC 0011).
    pub fn ime_wanted(&self) -> bool {
        self.focused_text_input_index().is_some()
    }

    /// Keep the elements of every submitted frame from the next one on, for
    /// [`node_at`](Self::node_at) and [`focused_path`](Self::focused_path). Off by default.
    pub fn retain_nodes(&mut self) {
        self.retain_nodes = true;
    }

    /// The node of the last submitted frame at a path of child indices, as
    /// [`PreparedFrame::node_at`](crate::PreparedFrame::node_at) takes it. `None` without such a
    /// node, and before a frame was submitted after [`retain_nodes`](Self::retain_nodes).
    pub fn node_at(&self, indices: &[usize]) -> Option<CommittedNode<'_>> {
        record_at(&self.committed_nodes, indices).map(CommittedNode::new)
    }

    /// The path of the node of the last submitted frame whose occurrence has focus now.
    pub fn focused_path(&self) -> Option<Vec<usize>> {
        let focus = self.focus.as_ref()?;
        let index = self
            .focus_order
            .iter()
            .position(|entry| &entry.occurrence == focus)?;
        let target = self
            .committed_nodes
            .iter()
            .position(|node| node.focus_index == Some(index))?;
        path_of(&self.committed_nodes, target)
    }

    /// Take and clear any pending request to end the platform IME composition (RFC 0011).
    pub fn take_ime_end_request(&mut self) -> bool {
        std::mem::replace(&mut self.ime_end_requested, false)
    }

    /// IME cursor area of the latest submitted frame in logical window coordinates, or `None`
    /// (RFC 0011 IME).
    pub fn ime_cursor_area(&self) -> Option<Rect> {
        self.ime_cursor_area
    }

    /// Scale factor committed alongside the latest submitted frame.
    pub fn committed_scale_factor(&self) -> f64 {
        self.committed_scale_factor
    }

    /// Monotonic counter incremented on every `FrameStatus::Rendered` submission.
    pub fn submitted_frame_seq(&self) -> u64 {
        self.submitted_frame_seq
    }

    fn start_ime_drain_and_end_request(&mut self) {
        self.ime_drain = ImeDrainState {
            active: true,
            saw_enabled: false,
        };
        self.ime_end_requested = true;
    }

    fn cancel_open_composition(&mut self) -> bool {
        let had_open = self
            .edit_state
            .as_mut()
            .and_then(|edit| edit.composition.take())
            .is_some();
        if had_open {
            self.start_ime_drain_and_end_request();
        }
        had_open
    }

    /// Pointer cursor requested for the current hover target (RFC 0011).
    pub fn pointer_cursor(&self) -> PointerCursor {
        let Some(hovered) = self.pointer.hovered_button.as_ref() else {
            return PointerCursor::Default;
        };
        match self
            .hit_buttons
            .iter()
            .find(|hit| hit.occurrence(self.generation) == *hovered)
            .map(|hit| hit.kind)
        {
            Some(FocusKind::Button) => PointerCursor::Pointer,
            Some(FocusKind::TextInput) => PointerCursor::Text,
            None => PointerCursor::Default,
        }
    }

    pub fn is_hovering_button(&self) -> bool {
        self.pointer_cursor() == PointerCursor::Pointer
    }

    pub fn clear_pointer(&mut self) -> bool {
        self.pointer.clear()
    }

    pub fn record_error(&mut self, error: String) {
        self.exit.record(error);
    }

    /// First fatal error recorded on this coordinator, if any.
    pub fn recorded_error(&self) -> Option<&str> {
        self.exit.first_error.as_deref()
    }

    pub fn set_initial_scale_factor(&mut self, scale_factor: f64) {
        self.committed_scale_factor = scale_factor;
        self.window_scale_factor = scale_factor;
    }

    pub fn window_scale_factor(&self) -> f64 {
        self.window_scale_factor
    }

    pub fn component_name(&self) -> &str {
        self.component.component().name()
    }

    /// Program and root component id of the active generation (the one whose frame was submitted
    /// last, or the initial generation before the first frame). Changes only when a reload
    /// candidate commits on `FrameStatus::Rendered`.
    pub fn current_schema(&self) -> (Arc<ExecutableProgram>, ComponentId) {
        (
            Arc::clone(&self.component.program),
            self.component.component_id,
        )
    }

    /// Apply a batch of queued [`HostWrite`]s to root props between frames inside one reactive
    /// batch (RFC 0010). Reports per-write failures to `errors` only after the batch completes,
    /// leaves pointer press/hover state and hit targets untouched, and returns `true` when at
    /// least one write applied and a redraw is needed.
    pub fn apply_host_writes(
        &mut self,
        writes: Vec<HostWrite>,
        errors: &mut impl RuntimeErrorSink,
    ) -> bool {
        let (applied_any, batch_errors) = self.component.apply_host_writes(writes);
        for err in batch_errors {
            errors.report(err);
        }
        applied_any
    }

    /// Hand all queued [`HostEvent`]s to the host in invocation order, emptying the event queue
    /// and resetting its capacity counters (RFC 0010).
    pub fn take_host_events(&mut self) -> Vec<HostEvent> {
        self.host_events.take()
    }

    pub fn has_pending_reload(&self) -> bool {
        self.pending.is_some()
    }

    pub fn finish(self, event_loop: Result<(), impl fmt::Display>) -> Result<(), String> {
        self.exit.finish(event_loop)
    }

    #[cfg(feature = "test-support")]
    pub fn hit_button_rects(&self) -> Vec<Rect> {
        self.hit_buttons.iter().map(|b| b.rect).collect()
    }

    /// True after a DPI scale-factor change is observed until a frame rendered at that scale
    /// factor commits via `FrameStatus::Rendered`. While true, clicks are suspended so pointers
    /// cannot hit a mismatched button relative to the last submitted frame.
    pub(crate) fn is_scale_factor_pending(&self) -> bool {
        self.has_presented_frame
            && (self.window_scale_factor - self.committed_scale_factor).abs() > f64::EPSILON
    }

    /// Unified scale-factor synchronization point called from `render`, `ScaleFactorChanged`,
    /// `CursorMoved`, and `MouseInput` BEFORE any hit-test or frame-eval early return.
    fn sync_window_scale_factor(&mut self, scale_factor: f64) -> bool {
        if !scale_factor.is_finite() || scale_factor <= 0.0 {
            return false;
        }
        if !self.has_presented_frame {
            self.committed_scale_factor = scale_factor;
        }
        self.window_scale_factor = scale_factor;
        if self.is_scale_factor_pending() {
            self.pointer.cursor_pos = None;
            let had_hover = self.pointer.hovered_button.take().is_some();
            let had_press = self.pointer.pressed_button.take().is_some();
            return had_hover || had_press;
        }
        false
    }

    #[cfg(test)]
    pub(crate) fn button_occurrence(&self, index: usize) -> Option<OccurrenceId> {
        self.hit_buttons
            .iter()
            .find(|b| b.index == index)
            .map(|b| b.occurrence(self.generation))
    }

    fn update_hover(&mut self) -> bool {
        if self.is_scale_factor_pending() {
            return self.pointer.hovered_button.take().is_some();
        }
        let next = self
            .pointer
            .cursor_pos
            .and_then(|(x, y)| hit_test_button(&self.hit_buttons, x, y))
            .map(|b| b.occurrence(self.generation));
        if next != self.pointer.hovered_button {
            self.pointer.hovered_button = next;
            true
        } else {
            false
        }
    }

    pub fn on_cursor_moved(&mut self, physical_x: f64, physical_y: f64, scale_factor: f64) -> bool {
        let cleared = self.sync_window_scale_factor(scale_factor);
        self.pointer.physical_pos = Some((physical_x, physical_y));
        if self.is_scale_factor_pending() {
            return cleared;
        }
        self.pointer.cursor_pos = Some((
            (physical_x / self.committed_scale_factor) as f32,
            (physical_y / self.committed_scale_factor) as f32,
        ));
        self.update_hover() || cleared
    }

    /// The point lies in the viewport and in every clip around it, the enclosing scroll views among
    /// them.
    fn scroll_view_contains(&self, idx: usize, px: f32, py: f32) -> bool {
        let sv = &self.scroll_views[idx];
        sv.viewport.contains(px, py)
            && sv
                .clips
                .as_deref()
                .is_none_or(|clips| clips.iter().all(|clip| clip.contains(px, py)))
    }

    /// Handle a translated mouse-wheel event against the committed scroll viewports
    /// (RFC 0011 ScrollView). Returns `true` when a redraw is needed.
    pub fn on_mouse_wheel(&mut self, delta: WheelDelta, scale_factor: f64) -> bool {
        let cleared = self.sync_window_scale_factor(scale_factor);
        if self.is_scale_factor_pending() {
            return cleared;
        }
        let Some((px, py)) = self.pointer.cursor_pos else {
            return cleared;
        };
        let logical_y = match delta {
            WheelDelta::Lines { x: _, y } => {
                if !y.is_finite() || y == 0.0 {
                    return cleared;
                }
                f64::from(y) * WHEEL_PIXELS_PER_LINE
            }
            WheelDelta::Pixels { x: _, y } => {
                if !y.is_finite() || y == 0.0 {
                    return cleared;
                }
                if !self.committed_scale_factor.is_finite() || self.committed_scale_factor <= 0.0 {
                    return cleared;
                }
                y / self.committed_scale_factor
            }
        };
        if logical_y.is_nan() || logical_y == 0.0 {
            return cleared;
        }
        let target_idx = self
            .scroll_views
            .iter()
            .enumerate()
            .rev()
            .find(|(idx, _)| self.scroll_view_contains(*idx, px, py))
            .map(|(idx, _)| idx);

        let mut cur = target_idx;
        while let Some(idx) = cur {
            let range = self.scroll_views[idx].range;
            let old = self.scroll_views[idx].offset;
            let next_f64 = (f64::from(old) - logical_y).clamp(0.0, f64::from(range));
            let next = (next_f64 as f32).clamp(0.0, range);
            let next = if next == 0.0 { 0.0 } else { next };
            if next != old {
                self.scroll_views[idx].offset = next;
                let occ = self.scroll_views[idx].occurrence.clone();
                self.scroll_offsets.insert(occ, next);
                return true;
            }
            cur = self.scroll_views[idx].parent;
        }
        cleared
    }

    /// Record a window scale-factor change and suspend hover/press/click interactions until a
    /// frame rendered at `new_scale_factor` commits via `FrameStatus::Rendered`.
    pub fn on_scale_factor_changed(&mut self, new_scale_factor: f64) -> bool {
        if !new_scale_factor.is_finite() || new_scale_factor <= 0.0 {
            return false;
        }
        let cleared = self.sync_window_scale_factor(new_scale_factor);
        if self.is_scale_factor_pending() {
            return cleared;
        }
        if let Some(pos) = self.pointer.logical_position(self.committed_scale_factor) {
            self.pointer.cursor_pos = Some(pos);
            let mut changed = self.update_hover();
            if self.pointer.pressed_button.is_some()
                && self.pointer.pressed_button != self.pointer.hovered_button
            {
                self.pointer.pressed_button = None;
                changed = true;
            }
            changed
        } else {
            self.pointer.pressed_button.take().is_some()
        }
    }

    fn prepare_candidate_frame(
        &mut self,
        viewport: Size,
        observed_scale_factor: f64,
        host: &mut dyn FrameHost,
        errors: &mut dyn RuntimeErrorSink,
    ) -> Result<FrameSubmission, RenderStepOutcome> {
        // Sync window scale factor BEFORE any early return so a failed/NeedsRedraw candidate
        // frame at a newly observed DPI still suspends stale clicks immediately.
        let _ = self.sync_window_scale_factor(observed_scale_factor);
        if let Some(revision) = self.pending.as_ref().filter(|_| self.has_presented_frame) {
            let preserve = self.entry.as_ref() == Some(&revision.entry)
                && self.component.component().name() == revision.component_name();
            let next_generation = self
                .generation
                .checked_add(1)
                .expect("reload generation counter overflow");
            let staged_cancel_composition = self
                .edit_state
                .as_ref()
                .is_some_and(EditState::has_open_composition);
            host.stage_started(FrameStage::Prepare);
            let retain_nodes = self.retain_nodes;
            let candidate = self
                .component
                .migrate_and_prepare(
                    revision,
                    preserve,
                    viewport,
                    self.max_frame_text_bytes,
                    host,
                )
                .and_then(|(mut live, frame)| {
                    let hover = self
                        .pointer
                        .logical_position(observed_scale_factor)
                        .and_then(|(x, y)| frame.target_occurrence_at(x, y, next_generation));
                    let hover_idx = hover.as_ref().map(|(idx, _)| *idx);
                    let background = Color::from_rgba8(frame.window_background().0);
                    let empty_offsets = ScrollOffsetMap::new();
                    let mut frame = frame;
                    frame.retain_nodes = retain_nodes;
                    match frame.paint(
                        next_generation,
                        hover_idx,
                        None,
                        None,
                        None,
                        &empty_offsets,
                        None,
                        host,
                    ) {
                        Ok(painted) => Ok(FrameSubmission {
                            list: painted.display_list,
                            background,
                            buttons: painted.hit_buttons,
                            focus_order: painted.focus_order,
                            staged_focus: None,
                            staged_edit_state: None,
                            staged_cancel_composition,
                            staged_cursor_area: None,
                            scroll_views: painted.scroll_views,
                            scroll_offsets: painted.scroll_offsets,
                            nodes: painted.nodes,
                            replacement: Some((live, hover.map(|(_, occ)| occ))),
                        }),
                        Err(err) => {
                            live.abandon_preparation();
                            Err(err)
                        }
                    }
                });
            match candidate {
                Ok(frame) => return Ok(frame),
                Err(err) => {
                    errors.report(RuntimeError::Reload(err));
                    self.pending = None;
                }
            }
        }
        let had_open_composition = self
            .edit_state
            .as_ref()
            .is_some_and(EditState::has_open_composition);
        host.stage_started(FrameStage::Prepare);
        let prepared = prepare_frame_dyn(
            &mut self.component,
            viewport,
            self.max_frame_text_bytes,
            host,
            None,
        )
        .and_then(|mut frame| {
            frame.retain_nodes = self.retain_nodes;
            let hovered_idx = self
                .pointer
                .hovered_button
                .as_ref()
                .and_then(|occ| frame.index_of_occurrence(self.generation, occ));
            let pressed_idx = self
                .pointer
                .pressed_button
                .as_ref()
                .and_then(|occ| frame.index_of_occurrence(self.generation, occ));
            let focused_idx = self
                .focus
                .as_ref()
                .and_then(|occ| frame.index_of_occurrence(self.generation, occ));
            let focus_lost_composition =
                self.focus.is_some() && focused_idx.is_none() && had_open_composition;
            let scroll_into_view =
                match (self.pending_scroll_into_view.as_ref(), self.focus.as_ref()) {
                    (Some(req), Some(focused)) if req == focused => focused_idx,
                    _ => None,
                };
            let background = Color::from_rgba8(frame.window_background().0);
            match frame.paint(
                self.generation,
                hovered_idx,
                pressed_idx,
                focused_idx,
                self.edit_state.as_ref(),
                &self.scroll_offsets,
                scroll_into_view,
                host,
            ) {
                Ok(painted) => Ok((background, painted, focus_lost_composition)),
                Err(err) => {
                    self.component.abandon_preparation();
                    Err(err)
                }
            }
        });
        match prepared {
            Ok((background, painted, focus_lost_composition)) => Ok(FrameSubmission {
                list: painted.display_list,
                background,
                buttons: painted.hit_buttons,
                focus_order: painted.focus_order,
                staged_focus: painted.focused_order_index,
                staged_edit_state: painted.staged_edit_state,
                staged_cancel_composition: focus_lost_composition
                    || painted.staged_cancel_composition,
                staged_cursor_area: painted.staged_cursor_area,
                scroll_views: painted.scroll_views,
                scroll_offsets: painted.scroll_offsets,
                nodes: painted.nodes,
                replacement: None,
            }),
            Err(err) => {
                if !self.has_presented_frame {
                    self.exit
                        .record(format!("initial frame evaluation failed: {err}"));
                    Err(RenderStepOutcome::ExitWithError)
                } else {
                    errors.report(RuntimeError::Frame(err));
                    Err(RenderStepOutcome::Continue {
                        needs_redraw: false,
                    })
                }
            }
        }
    }

    fn abandon_candidate(&mut self, mut candidate: FrameSubmission) {
        drop(candidate.list);
        drop(candidate.buttons);
        drop(candidate.focus_order);
        drop(candidate.scroll_views);
        drop(candidate.scroll_offsets);
        drop(candidate.nodes);
        if let Some((mut live, _)) = candidate.replacement.take() {
            live.abandon_preparation();
        } else {
            self.component.abandon_preparation();
        }
    }

    fn finish_present(
        &mut self,
        candidate: FrameSubmission,
        candidate_scale_factor: f64,
        status: Result<FrameStatus, String>,
        errors: &mut dyn RuntimeErrorSink,
    ) -> RenderStepOutcome {
        match status {
            Ok(FrameStatus::Rendered) => {
                self.occluded = false;
                self.hit_buttons = candidate.buttons;
                self.focus_order = candidate.focus_order;
                self.scroll_views = candidate.scroll_views;
                self.scroll_offsets = candidate.scroll_offsets;
                self.committed_nodes = candidate.nodes;
                self.pending_scroll_into_view = None;
                self.focus = candidate
                    .staged_focus
                    .and_then(|idx| self.focus_order.get(idx))
                    .map(|entry| entry.occurrence.clone());
                self.edit_state = if self.focus.is_some() {
                    candidate.staged_edit_state
                } else {
                    None
                };
                self.ime_cursor_area = if self.focus.is_some() {
                    candidate.staged_cursor_area
                } else {
                    None
                };
                if candidate.staged_cancel_composition {
                    self.start_ime_drain_and_end_request();
                }
                let report = if let Some((component, painted_hover)) = candidate.replacement {
                    self.component = component;
                    self.generation = self
                        .generation
                        .checked_add(1)
                        .expect("reload generation counter overflow");
                    self.entry = self.pending.take().map(|revision| revision.entry);
                    self.pointer.pressed_button = None;
                    self.pointer.hovered_button = painted_hover;
                    self.component
                        .commit_preparation_with_events(&mut self.host_events)
                } else {
                    self.component
                        .commit_preparation_with_events(&mut self.host_events)
                };
                for err in report.errors {
                    errors.report(RuntimeError::Action(err));
                }
                if candidate_scale_factor.is_finite() && candidate_scale_factor > 0.0 {
                    self.committed_scale_factor = candidate_scale_factor;
                }
                self.has_presented_frame = true;
                self.submitted_frame_seq = self.submitted_frame_seq.wrapping_add(1);
                if !self.is_scale_factor_pending() {
                    if let Some(pos) = self.pointer.logical_position(self.committed_scale_factor) {
                        self.pointer.cursor_pos = Some(pos);
                    }
                }
                let hover_changed = self.update_hover();
                RenderStepOutcome::Continue {
                    needs_redraw: hover_changed || self.pending.is_some() || report.wrote_state,
                }
            }
            Ok(FrameStatus::Occluded) => {
                self.abandon_candidate(candidate);
                self.occluded = true;
                RenderStepOutcome::Continue {
                    needs_redraw: false,
                }
            }
            Ok(FrameStatus::Skipped) => {
                self.abandon_candidate(candidate);
                RenderStepOutcome::Continue {
                    needs_redraw: false,
                }
            }
            Ok(FrameStatus::NeedsRedraw) => {
                self.abandon_candidate(candidate);
                RenderStepOutcome::Continue { needs_redraw: true }
            }
            Err(err) => {
                self.abandon_candidate(candidate);
                self.exit.record(format!("render error: {err}"));
                RenderStepOutcome::ExitWithError
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn render_step<M, P>(
        &mut self,
        viewport: Size,
        measure_text: M,
        present: P,
    ) -> RenderStepOutcome
    where
        M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
        P: FnOnce(&DisplayList) -> Result<FrameStatus, String>,
    {
        let mut sink = Vec::new();
        self.render_step_with_scale_and_diag(
            viewport,
            self.window_scale_factor,
            measure_text,
            present,
            &mut sink,
        )
    }

    #[cfg(test)]
    pub(crate) fn render_step_with_diag<M, P>(
        &mut self,
        viewport: Size,
        measure_text: M,
        present: P,
        diag_out: &mut impl RuntimeErrorSink,
    ) -> RenderStepOutcome
    where
        M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
        P: FnOnce(&DisplayList) -> Result<FrameStatus, String>,
    {
        self.render_step_with_scale_and_diag(
            viewport,
            self.window_scale_factor,
            measure_text,
            present,
            diag_out,
        )
    }

    #[cfg(test)]
    pub(crate) fn render_step_with_scale_and_diag<M, P>(
        &mut self,
        viewport: Size,
        scale_factor: f64,
        measure_text: M,
        present: P,
        diag_out: &mut impl RuntimeErrorSink,
    ) -> RenderStepOutcome
    where
        M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
        P: FnOnce(&DisplayList) -> Result<FrameStatus, String>,
    {
        self.render_step_with_queries_and_diag(
            viewport,
            scale_factor,
            measure_text,
            FakeTextQuery,
            present,
            diag_out,
        )
    }

    #[cfg(test)]
    pub(crate) fn render_step_with_queries_and_diag<M, Q, P>(
        &mut self,
        viewport: Size,
        scale_factor: f64,
        measure_text: M,
        query: Q,
        present: P,
        diag_out: &mut impl RuntimeErrorSink,
    ) -> RenderStepOutcome
    where
        M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
        Q: TextQuery,
        P: FnOnce(&DisplayList) -> Result<FrameStatus, String>,
    {
        let mut host = ClosureFrameHost {
            measure: measure_text,
            query,
        };
        let candidate =
            match self.prepare_candidate_frame(viewport, scale_factor, &mut host, diag_out) {
                Ok(built) => built,
                Err(outcome) => return outcome,
            };
        let status = present(&candidate.list);
        self.finish_present(candidate, scale_factor, status, diag_out)
    }

    fn eval_text_input_current_value(
        &mut self,
        entry_idx: usize,
        errors: &mut impl RuntimeErrorSink,
    ) -> String {
        let Some(entry) = self.focus_order.get(entry_idx) else {
            return String::new();
        };
        let Some(ti) = entry.text_input.as_ref() else {
            return String::new();
        };
        let owner = entry.occurrence.owner;
        let node = entry.occurrence.node;
        let loop_values = entry.loop_values.clone();
        let fallback = ti.frame_value.to_string();
        let program = Arc::clone(&self.component.program);
        let comp_id = self.component.instance_component_id(owner);
        let Some(value_expr) = program
            .component(comp_id)
            .node(node)
            .as_element()
            .and_then(ElementViewNode::value)
        else {
            errors.report(RuntimeError::Action(
                "`TextInput` is missing its value expression".to_string(),
            ));
            return fallback;
        };
        match self
            .component
            .eval_in_loop_values(owner, &loop_values, value_expr)
        {
            Ok(Value::String(s)) => s.text.as_ref().to_owned(),
            Ok(other) => {
                errors.report(RuntimeError::Action(format!(
                    "element `TextInput` value expected `string`, found `{other}`"
                )));
                fallback
            }
            Err(err) => {
                errors.report(RuntimeError::Action(err));
                fallback
            }
        }
    }

    fn focus_text_input_at(&mut self, entry_idx: usize, errors: &mut impl RuntimeErrorSink) {
        let text = self.eval_text_input_current_value(entry_idx, errors);
        let caret = text.chars().count();
        self.edit_state = Some(EditState {
            text,
            caret,
            text_offset: 0.0,
            composition: None,
        });
    }

    fn refresh_focused_from_current(
        &mut self,
        entry_idx: usize,
        errors: &mut impl RuntimeErrorSink,
    ) -> RefreshOutcome {
        let current = self.eval_text_input_current_value(entry_idx, errors);
        match self.edit_state.as_mut() {
            Some(edit) if edit.text == current => RefreshOutcome {
                changed: false,
                canceled_composition: false,
            },
            Some(edit) => {
                edit.caret = current.chars().count();
                edit.text = current;
                let canceled_composition = edit.composition.take().is_some();
                if canceled_composition {
                    self.start_ime_drain_and_end_request();
                }
                RefreshOutcome {
                    changed: true,
                    canceled_composition,
                }
            }
            None => {
                let caret = current.chars().count();
                self.edit_state = Some(EditState {
                    text: current,
                    caret,
                    text_offset: 0.0,
                    composition: None,
                });
                RefreshOutcome {
                    changed: true,
                    canceled_composition: false,
                }
            }
        }
    }

    fn place_caret_from_press(&mut self, entry_idx: usize, text_query: &mut dyn TextQuery) {
        let Some(edit) = self.edit_state.as_mut() else {
            return;
        };
        if edit.text.is_empty() {
            edit.caret = 0;
            return;
        }
        if edit.text.len() > DEFAULT_MAX_FRAME_TEXT_BYTES {
            return;
        }
        let Some((pointer_x, _)) = self.pointer.cursor_pos else {
            return;
        };
        let Some(ti) = self
            .focus_order
            .get(entry_idx)
            .and_then(|entry| entry.text_input.as_ref())
        else {
            return;
        };
        let x = pointer_x - ti.content_rect.x + edit.text_offset;
        let displayed = normalize_displayed_line_borrowed(&edit.text);
        if let Some(byte_offset) =
            text_query.line_boundary_at(&displayed, ti.font_size, ti.weight, x)
        {
            edit.caret = byte_to_scalar(&displayed, byte_offset);
        }
    }

    fn apply_text_insert(
        &mut self,
        entry_idx: usize,
        raw_text: &str,
        errors: &mut impl RuntimeErrorSink,
    ) -> KeyOutcome {
        let Some(entry) = self.focus_order.get(entry_idx) else {
            return KeyOutcome {
                consumed: true,
                needs_redraw: false,
            };
        };
        if entry
            .text_input
            .as_ref()
            .and_then(|ti| ti.on_change)
            .is_none()
        {
            return KeyOutcome {
                consumed: true,
                needs_redraw: false,
            };
        }

        let (_, ins_scalars) = filtered_insert_len_and_count(raw_text);
        if ins_scalars == 0 {
            return KeyOutcome {
                consumed: true,
                needs_redraw: false,
            };
        }

        let refresh = self.refresh_focused_from_current(entry_idx, errors);
        let edited = self.apply_text_insert_after_refresh(entry_idx, raw_text, errors);
        KeyOutcome {
            consumed: true,
            needs_redraw: edited || refresh.changed,
        }
    }

    fn apply_text_insert_after_refresh(
        &mut self,
        entry_idx: usize,
        raw_text: &str,
        errors: &mut impl RuntimeErrorSink,
    ) -> bool {
        let Some(entry) = self.focus_order.get(entry_idx) else {
            return false;
        };
        let Some(on_change) = entry.text_input.as_ref().and_then(|ti| ti.on_change) else {
            return false;
        };
        let owner = entry.occurrence.owner;
        let loop_values = entry.loop_values.clone();

        let (ins_bytes, ins_scalars) = filtered_insert_len_and_count(raw_text);
        if ins_scalars == 0 {
            return false;
        }

        let Some(edit) = self.edit_state.as_ref() else {
            return false;
        };
        let Some(total_bytes) = edit.text.len().checked_add(ins_bytes) else {
            return false;
        };
        if total_bytes > DEFAULT_MAX_INTERPOLATED_STRING_BYTES {
            return false;
        }

        let caret = edit.caret.min(edit.text.chars().count());
        let caret_byte = scalar_to_byte(&edit.text, caret);
        let mut proposal = String::with_capacity(total_bytes);
        proposal.push_str(&edit.text[..caret_byte]);
        for ch in raw_text.chars() {
            if !ch.is_control() {
                proposal.push(ch);
            }
        }
        proposal.push_str(&edit.text[caret_byte..]);
        debug_assert_eq!(proposal.len(), total_bytes);
        let new_caret = caret + ins_scalars;

        let param = Value::String(SharedStr::from(proposal.clone()));
        let (res, _wrote_state) = self.component.run_action_in_with_params_loops_and_events(
            owner,
            on_change,
            &[param],
            &loop_values,
            &mut self.host_events,
        );
        if let Err(err) = res {
            errors.report(RuntimeError::Action(err));
        }
        if let Some(edit) = self.edit_state.as_mut() {
            edit.text = proposal;
            edit.caret = new_caret;
        }
        true
    }

    fn apply_text_delete(
        &mut self,
        entry_idx: usize,
        forward: bool,
        errors: &mut impl RuntimeErrorSink,
    ) -> KeyOutcome {
        let Some(entry) = self.focus_order.get(entry_idx) else {
            return KeyOutcome {
                consumed: true,
                needs_redraw: false,
            };
        };
        let Some(on_change) = entry.text_input.as_ref().and_then(|ti| ti.on_change) else {
            return KeyOutcome {
                consumed: true,
                needs_redraw: false,
            };
        };
        let owner = entry.occurrence.owner;
        let loop_values = entry.loop_values.clone();

        let refreshed = self.refresh_focused_from_current(entry_idx, errors).changed;
        let Some(edit) = self.edit_state.as_ref() else {
            return KeyOutcome {
                consumed: true,
                needs_redraw: refreshed,
            };
        };
        let scalar_count = edit.text.chars().count();
        let caret = edit.caret.min(scalar_count);
        let (start_byte, end_byte, new_caret) = if forward {
            if caret >= scalar_count {
                return KeyOutcome {
                    consumed: true,
                    needs_redraw: refreshed,
                };
            }
            let start = scalar_to_byte(&edit.text, caret);
            let Some(ch) = edit.text[start..].chars().next() else {
                return KeyOutcome {
                    consumed: true,
                    needs_redraw: refreshed,
                };
            };
            (start, start + ch.len_utf8(), caret)
        } else {
            if caret == 0 {
                return KeyOutcome {
                    consumed: true,
                    needs_redraw: refreshed,
                };
            }
            let start = scalar_to_byte(&edit.text, caret - 1);
            let end = scalar_to_byte(&edit.text, caret);
            (start, end, caret - 1)
        };
        let total_bytes = start_byte + (edit.text.len() - end_byte);
        if total_bytes > DEFAULT_MAX_INTERPOLATED_STRING_BYTES {
            return KeyOutcome {
                consumed: true,
                needs_redraw: refreshed,
            };
        }

        let mut proposal = String::with_capacity(total_bytes);
        proposal.push_str(&edit.text[..start_byte]);
        proposal.push_str(&edit.text[end_byte..]);
        debug_assert_eq!(proposal.len(), total_bytes);

        let param = Value::String(SharedStr::from(proposal.clone()));
        let (res, _wrote_state) = self.component.run_action_in_with_params_loops_and_events(
            owner,
            on_change,
            &[param],
            &loop_values,
            &mut self.host_events,
        );
        if let Err(err) = res {
            errors.report(RuntimeError::Action(err));
        }
        if let Some(edit) = self.edit_state.as_mut() {
            edit.text = proposal;
            edit.caret = new_caret;
        }
        KeyOutcome {
            consumed: true,
            needs_redraw: true,
        }
    }

    pub fn on_mouse_pressed_at_scale(
        &mut self,
        scale_factor: f64,
        text_query: &mut dyn TextQuery,
        errors: &mut impl RuntimeErrorSink,
    ) {
        let _ = self.sync_window_scale_factor(scale_factor);
        if self.is_scale_factor_pending() {
            self.pointer.pressed_button = None;
            return;
        }
        self.pending_scroll_into_view = None;
        self.pointer.pressed_button = self.pointer.hovered_button.clone();
        let Some(hovered_occ) = self.pointer.hovered_button.clone() else {
            self.cancel_open_composition();
            self.focus = None;
            self.edit_state = None;
            return;
        };
        let Some(hit_kind) = self
            .hit_buttons
            .iter()
            .find(|hit| hit.occurrence(self.generation) == hovered_occ)
            .map(|hit| hit.kind)
        else {
            self.cancel_open_composition();
            self.focus = None;
            self.edit_state = None;
            return;
        };
        match hit_kind {
            FocusKind::Button => {}
            FocusKind::TextInput => {
                let Some(entry_idx) = self
                    .focus_order
                    .iter()
                    .position(|entry| entry.occurrence == hovered_occ)
                else {
                    return;
                };
                if self.focus.as_ref() != Some(&hovered_occ) {
                    self.cancel_open_composition();
                    self.focus = Some(hovered_occ);
                    self.focus_text_input_at(entry_idx, errors);
                } else {
                    self.cancel_open_composition();
                    let _ = self.refresh_focused_from_current(entry_idx, errors);
                }
                self.place_caret_from_press(entry_idx, text_query);
            }
        }
    }

    /// Handle a translated IME event against the last submitted frame (RFC 0011 IME).
    ///
    /// Returns `true` when the host should request a redraw.
    pub fn on_ime_event(&mut self, event: &ImeEvent, errors: &mut impl RuntimeErrorSink) -> bool {
        match event {
            ImeEvent::Enabled => {
                if self.ime_drain.active {
                    self.ime_drain.saw_enabled = true;
                }
                self.edit_state
                    .as_mut()
                    .and_then(|edit| edit.composition.take())
                    .is_some_and(|comp| comp.preedit.is_some())
            }
            ImeEvent::Disabled => {
                if self.ime_drain.active && self.ime_drain.saw_enabled {
                    self.ime_drain = ImeDrainState::default();
                }
                self.edit_state
                    .as_mut()
                    .and_then(|edit| edit.composition.take())
                    .is_some_and(|comp| comp.preedit.is_some())
            }
            ImeEvent::Preedit { text, cursor } => {
                let Some(entry_idx) = self.focused_text_input_index() else {
                    return false;
                };
                let effective_text = if text.len() > MAX_IME_PREEDIT_BYTES {
                    ""
                } else {
                    text.as_str()
                };
                let has_open = self
                    .edit_state
                    .as_ref()
                    .is_some_and(EditState::has_open_composition);

                if effective_text.is_empty() {
                    if !has_open {
                        return false;
                    }
                    return self
                        .edit_state
                        .as_mut()
                        .and_then(|edit| edit.composition.as_mut())
                        .and_then(|comp| comp.preedit.take())
                        .is_some();
                }

                let new_preedit = ImePreedit {
                    text: effective_text.to_owned(),
                    cursor: validate_preedit_cursor(effective_text, cursor.as_ref()),
                };

                if !has_open {
                    let _ = self.refresh_focused_from_current(entry_idx, errors);
                    if let Some(edit) = self.edit_state.as_mut() {
                        edit.composition = Some(CompositionState {
                            preedit: Some(new_preedit),
                        });
                    }
                    self.ime_drain = ImeDrainState::default();
                    true
                } else {
                    debug_assert!(!self.ime_drain.active);
                    if let Some(comp) = self
                        .edit_state
                        .as_mut()
                        .and_then(|edit| edit.composition.as_mut())
                    {
                        let next = Some(new_preedit);
                        let changed = comp.preedit != next;
                        comp.preedit = next;
                        changed
                    } else {
                        false
                    }
                }
            }
            ImeEvent::Commit(raw_text) => {
                let Some(entry_idx) = self.focused_text_input_index() else {
                    return false;
                };
                if self.ime_drain.active {
                    return false;
                }
                let had_shown_preedit = self
                    .edit_state
                    .as_ref()
                    .is_some_and(EditState::has_shown_preedit);
                let refresh = self.refresh_focused_from_current(entry_idx, errors);
                if refresh.canceled_composition {
                    return true;
                }
                let edited = self.apply_text_insert_after_refresh(entry_idx, raw_text, errors);
                if let Some(edit) = self.edit_state.as_mut() {
                    edit.composition = None;
                }
                edited || refresh.changed || had_shown_preedit
            }
        }
    }

    /// Handle a translated key press against the last submitted frame (RFC 0011 Keys).
    pub fn on_key_pressed(
        &mut self,
        key: &KeyPress,
        errors: &mut impl RuntimeErrorSink,
    ) -> KeyOutcome {
        if key.key == Key::Process {
            return KeyOutcome {
                consumed: true,
                needs_redraw: false,
            };
        }
        if let Some(edit) = self.edit_state.as_mut() {
            if let Some(comp) = edit.composition.as_ref() {
                if comp.preedit.is_some() {
                    return KeyOutcome {
                        consumed: true,
                        needs_redraw: false,
                    };
                }
                // Open composition with an empty preedit: end it without drain or end request,
                // then let the key act as it does outside a composition.
                edit.composition = None;
            }
        }
        match key.key {
            Key::Tab => {
                let len = self.focus_order.len();
                if len == 0 {
                    return KeyOutcome {
                        consumed: true,
                        needs_redraw: false,
                    };
                }
                let current = self.focus.as_ref().and_then(|occ| {
                    self.focus_order
                        .iter()
                        .position(|entry| &entry.occurrence == occ)
                });
                let next_idx = match (current, key.modifiers.shift) {
                    (None, false) => 0,
                    (None, true) => len - 1,
                    (Some(idx), false) => (idx + 1) % len,
                    (Some(idx), true) => (idx + len - 1) % len,
                };
                let next_occ = self.focus_order[next_idx].occurrence.clone();
                let next_kind = self.focus_order[next_idx].kind;
                let changed = self.focus.as_ref() != Some(&next_occ);
                if changed {
                    self.pending_scroll_into_view = Some(next_occ.clone());
                    self.focus = Some(next_occ);
                    match next_kind {
                        FocusKind::Button => {
                            self.edit_state = None;
                        }
                        FocusKind::TextInput => {
                            self.focus_text_input_at(next_idx, errors);
                        }
                    }
                }
                KeyOutcome {
                    consumed: true,
                    needs_redraw: changed,
                }
            }
            Key::Escape => {
                if key.repeat {
                    return KeyOutcome {
                        consumed: true,
                        needs_redraw: false,
                    };
                }
                if self.focus.take().is_some() {
                    self.edit_state = None;
                    self.pending_scroll_into_view = None;
                    KeyOutcome {
                        consumed: true,
                        needs_redraw: true,
                    }
                } else {
                    KeyOutcome {
                        consumed: false,
                        needs_redraw: false,
                    }
                }
            }
            Key::Process => KeyOutcome {
                consumed: true,
                needs_redraw: false,
            },
            _ => {
                let Some(focused_occ) = self.focus.as_ref() else {
                    return KeyOutcome {
                        consumed: false,
                        needs_redraw: false,
                    };
                };
                let Some(entry_idx) = self
                    .focus_order
                    .iter()
                    .position(|entry| &entry.occurrence == focused_occ)
                else {
                    return KeyOutcome {
                        consumed: false,
                        needs_redraw: false,
                    };
                };
                match self.focus_order[entry_idx].kind {
                    FocusKind::Button => match key.key {
                        Key::Enter | Key::Space => {
                            if key.repeat {
                                return KeyOutcome {
                                    consumed: false,
                                    needs_redraw: false,
                                };
                            }
                            let entry = &self.focus_order[entry_idx];
                            let Some(action) = entry.action else {
                                return KeyOutcome {
                                    consumed: false,
                                    needs_redraw: false,
                                };
                            };
                            let owner = entry.occurrence.owner;
                            let loop_values = entry.loop_values.clone();
                            if let Err(err) = self.component.run_action_in_with_loops_and_events(
                                owner,
                                action,
                                &loop_values,
                                &mut self.host_events,
                            ) {
                                errors.report(RuntimeError::Action(err));
                            }
                            KeyOutcome {
                                consumed: true,
                                needs_redraw: true,
                            }
                        }
                        _ => KeyOutcome {
                            consumed: false,
                            needs_redraw: false,
                        },
                    },
                    FocusKind::TextInput => match key.key {
                        Key::Enter => {
                            if key.repeat {
                                return KeyOutcome {
                                    consumed: false,
                                    needs_redraw: false,
                                };
                            }
                            let entry = &self.focus_order[entry_idx];
                            let Some(action) =
                                entry.text_input.as_ref().and_then(|ti| ti.on_submit)
                            else {
                                return KeyOutcome {
                                    consumed: false,
                                    needs_redraw: false,
                                };
                            };
                            let owner = entry.occurrence.owner;
                            let loop_values = entry.loop_values.clone();
                            let (res, wrote_state) =
                                self.component.run_action_in_with_params_loops_and_events(
                                    owner,
                                    action,
                                    &[],
                                    &loop_values,
                                    &mut self.host_events,
                                );
                            if let Err(err) = res {
                                errors.report(RuntimeError::Action(err));
                            }
                            KeyOutcome {
                                consumed: true,
                                needs_redraw: wrote_state,
                            }
                        }
                        Key::ArrowLeft | Key::ArrowRight | Key::Home | Key::End => {
                            let Some(edit) = self.edit_state.as_mut() else {
                                return KeyOutcome {
                                    consumed: true,
                                    needs_redraw: false,
                                };
                            };
                            let len = edit.text.chars().count();
                            let current = edit.caret.min(len);
                            let next = match key.key {
                                Key::ArrowLeft => current.saturating_sub(1),
                                Key::ArrowRight => (current + 1).min(len),
                                Key::Home => 0,
                                Key::End => len,
                                _ => current,
                            };
                            let changed = next != edit.caret;
                            edit.caret = next;
                            KeyOutcome {
                                consumed: true,
                                needs_redraw: changed,
                            }
                        }
                        Key::Backspace => self.apply_text_delete(entry_idx, false, errors),
                        Key::Delete => self.apply_text_delete(entry_idx, true, errors),
                        Key::Space | Key::Other => {
                            let shortcut_blocked = key.modifiers.super_key
                                || (key.modifiers.ctrl && !key.modifiers.alt);
                            if shortcut_blocked {
                                return KeyOutcome {
                                    consumed: false,
                                    needs_redraw: false,
                                };
                            }
                            let Some(raw_text) = key.text.as_deref().filter(|t| !t.is_empty())
                            else {
                                return KeyOutcome {
                                    consumed: false,
                                    needs_redraw: false,
                                };
                            };
                            self.apply_text_insert(entry_idx, raw_text, errors)
                        }
                        Key::Tab | Key::Escape | Key::Process => KeyOutcome {
                            consumed: false,
                            needs_redraw: false,
                        },
                    },
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn on_mouse_pressed(&mut self) {
        let mut ignored = Vec::new();
        self.on_mouse_pressed_at_scale(self.window_scale_factor, &mut FakeTextQuery, &mut ignored);
    }

    pub fn on_mouse_released_at_scale(
        &mut self,
        scale_factor: f64,
        errors: &mut impl RuntimeErrorSink,
    ) -> bool {
        let _ = self.sync_window_scale_factor(scale_factor);
        let clicked = self.pointer.pressed_button.take();
        if self.is_scale_factor_pending() {
            return true;
        }
        if let Some(pressed_occ) = clicked {
            if self.pointer.hovered_button.as_ref() == Some(&pressed_occ) {
                if let Some((owner, action, loop_values)) = self
                    .hit_buttons
                    .iter()
                    .find(|b| b.occurrence(self.generation) == pressed_occ)
                    .and_then(|b| {
                        b.action
                            .map(|action| (b.owner, action, b.loop_values.clone()))
                    })
                {
                    if let Err(err) = self.component.run_action_in_with_loops_and_events(
                        owner,
                        action,
                        &loop_values,
                        &mut self.host_events,
                    ) {
                        errors.report(RuntimeError::Action(err));
                        return false;
                    }
                }
            }
        }
        true
    }

    #[cfg(test)]
    pub(crate) fn on_mouse_released(&mut self, diag_out: &mut impl RuntimeErrorSink) -> bool {
        self.on_mouse_released_at_scale(self.window_scale_factor, diag_out)
    }

    pub fn on_occlusion_changed(&mut self, now_occluded: bool) -> bool {
        let should_redraw = should_redraw_after_occlusion(self.occluded, now_occluded);
        self.occluded = now_occluded;
        should_redraw
    }
}

/// Compute the UTF-8 byte length and scalar count of `text` after stripping Unicode `Cc`
/// control characters, without allocating.
fn filtered_insert_len_and_count(text: &str) -> (usize, usize) {
    let mut bytes = 0usize;
    let mut scalars = 0usize;
    for ch in text.chars() {
        if !ch.is_control() {
            bytes += ch.len_utf8();
            scalars += 1;
        }
    }
    (bytes, scalars)
}

/// The whole host seam of one redraw: preparation and the text queries of painting.
trait FrameHost: TextQuery + PrepareHost {}

impl<T: TextQuery + PrepareHost + ?Sized> FrameHost for T {}

struct RedrawHostFrameAdapter<'a, H: RedrawHost + ?Sized>(&'a mut H);

impl<H: RedrawHost + ?Sized> TextQuery for RedrawHostFrameAdapter<'_, H> {
    fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
        self.0.line_width(text, font_size, weight)
    }

    fn line_caret_x(&mut self, text: &str, font_size: f32, weight: FontWeight, byte: usize) -> f32 {
        self.0.line_caret_x(text, font_size, weight, byte)
    }

    fn line_boundary_at(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        x: f32,
    ) -> Option<usize> {
        self.0.line_boundary_at(text, font_size, weight, x)
    }

    fn line_spans(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        range: Range<usize>,
    ) -> Vec<(f32, f32)> {
        self.0.line_spans(text, font_size, weight, range)
    }
}

impl<H: RedrawHost + ?Sized> PrepareHost for RedrawHostFrameAdapter<'_, H> {
    fn measure_text(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        max_width: Option<f32>,
    ) -> Size {
        self.0.measure_text(text, font_size, weight, max_width)
    }

    fn stage_started(&mut self, stage: FrameStage) {
        self.0.stage_started(stage);
    }
}

#[cfg(test)]
struct ClosureFrameHost<M, Q> {
    measure: M,
    query: Q,
}

#[cfg(test)]
impl<M, Q: TextQuery> TextQuery for ClosureFrameHost<M, Q> {
    fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
        self.query.line_width(text, font_size, weight)
    }

    fn line_caret_x(&mut self, text: &str, font_size: f32, weight: FontWeight, byte: usize) -> f32 {
        self.query.line_caret_x(text, font_size, weight, byte)
    }

    fn line_boundary_at(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        x: f32,
    ) -> Option<usize> {
        self.query.line_boundary_at(text, font_size, weight, x)
    }

    fn line_spans(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        range: Range<usize>,
    ) -> Vec<(f32, f32)> {
        self.query.line_spans(text, font_size, weight, range)
    }
}

#[cfg(test)]
impl<M, Q> PrepareHost for ClosureFrameHost<M, Q>
where
    M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
    Q: TextQuery,
{
    fn measure_text(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        max_width: Option<f32>,
    ) -> Size {
        (self.measure)(text, font_size, weight, max_width)
    }
}

/// Host seam shared directly by production redraw loops and headless redraw tests.
pub trait RedrawHost: TextQuery {
    fn take_reload(&mut self) -> Option<ReloadUpdate> {
        None
    }

    fn poll_device_health(&mut self) -> Result<bool, String>;
    fn measure_text(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        max_width: Option<f32>,
    ) -> Size;
    fn present_frame(
        &mut self,
        display_list: &DisplayList,
        background: Color,
        scale_factor: f64,
    ) -> Result<FrameStatus, String>;

    /// A stage of the frame begins (RFC 0013 Stages). It ends when the next one begins or when
    /// [`present_frame`](Self::present_frame) is called. A redraw that fails, or whose reload
    /// candidate is superseded, returns without calling `present_frame`. A failed reload
    /// candidate is followed by a second [`FrameStage::Prepare`] in the same redraw.
    fn stage_started(&mut self, _stage: FrameStage) {}
}

/// Production redraw entry sequence shared directly by native hosts and headless tests:
/// 1. Synchronize window DPI scale factor FIRST (immediately clearing stale hover/press if DPI
///    changed, before device-recovery or zero-size early returns).
/// 2. Poll asynchronous GPU device health (even when minimized / 0x0).
/// 3. Return early on 0x0 physical dimensions (after DPI sync and device health check).
/// 4. Evaluate candidate frame, present via renderer, and atomically commit hit targets + DPI.
pub fn drive_window_redraw(
    coordinator: &mut FrameCoordinator,
    scale_factor: f64,
    phys_width: u32,
    phys_height: u32,
    host: &mut impl RedrawHost,
    errors: &mut impl RuntimeErrorSink,
) -> (RenderStepOutcome, bool) {
    let cursor_dirty = coordinator.sync_window_scale_factor(scale_factor);

    match host.poll_device_health() {
        Ok(true) => {
            return (
                RenderStepOutcome::Continue { needs_redraw: true },
                cursor_dirty,
            );
        }
        Ok(false) => {}
        Err(err) => {
            coordinator.exit.record(err);
            return (RenderStepOutcome::ExitWithError, cursor_dirty);
        }
    }

    if phys_width == 0 || phys_height == 0 {
        return (
            RenderStepOutcome::Continue {
                needs_redraw: false,
            },
            cursor_dirty,
        );
    }

    let viewport = Size {
        width: (f64::from(phys_width) / scale_factor) as f32,
        height: (f64::from(phys_height) / scale_factor) as f32,
    };

    drive_viewport_redraw(coordinator, viewport, scale_factor, host, errors)
}

/// The part of [`drive_window_redraw`] after the size computation: evaluate a candidate frame
/// for a viewport in logical pixels, present it, and commit it. It polls no device health and
/// accepts any viewport, so a tool without a window can ask for fractional sizes. The returned
/// flag says whether the pointer cursor may have changed.
pub fn drive_viewport_redraw(
    coordinator: &mut FrameCoordinator,
    viewport: Size,
    scale_factor: f64,
    host: &mut impl RedrawHost,
    errors: &mut impl RuntimeErrorSink,
) -> (RenderStepOutcome, bool) {
    let mut frame_host = RedrawHostFrameAdapter(host);
    let candidate = match coordinator.prepare_candidate_frame(
        viewport,
        scale_factor,
        &mut frame_host,
        errors,
    ) {
        Ok(built) => built,
        Err(outcome) => return (outcome, true),
    };

    // A newer result published during layout supersedes this candidate. Once handed to the
    // presenter a submission is in flight; later edits are handled by the next redraw.
    if candidate.replacement.is_some() {
        if let Some(latest) = host.take_reload() {
            coordinator.abandon_candidate(candidate);
            coordinator.accept_reload(latest);
            return (RenderStepOutcome::Continue { needs_redraw: true }, true);
        }
    }
    let status = host.present_frame(&candidate.list, candidate.background, scale_factor);
    let outcome = coordinator.finish_present(candidate, scale_factor, status, errors);
    (outcome, true)
}
