use std::fmt;
use std::io::Write;
use std::path::PathBuf;

#[cfg(feature = "test-support")]
use weft_layout::Rect;
use weft_layout::Size;
use weft_render::{should_redraw_after_occlusion, Color, DisplayList, FontWeight, FrameStatus};

use crate::frame::{
    hit_test_button, prepare_frame, ButtonOccurrence, HitButton, DEFAULT_MAX_FRAME_TEXT_BYTES,
};
use crate::live::LiveComponent;
use crate::reload::{ReloadUpdate, Revision};
use crate::write_diag_safe;

#[derive(Debug, Default)]
pub(crate) struct PointerState {
    pub(crate) physical_pos: Option<(f64, f64)>,
    pub(crate) cursor_pos: Option<(f32, f32)>,
    pub(crate) hovered_button: Option<ButtonOccurrence>,
    pub(crate) pressed_button: Option<ButtonOccurrence>,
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

struct FrameSubmission {
    list: DisplayList,
    background: Color,
    buttons: Vec<HitButton>,
    replacement: Option<(LiveComponent, Option<ButtonOccurrence>)>,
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
    /// Monotonically increasing reload generation counter included in every [`ButtonOccurrence`].
    pub(crate) generation: u64,
    pub(crate) entry: Option<PathBuf>,
    pub(crate) pending: Option<Revision>,
    pub(crate) hit_buttons: Vec<HitButton>,
    pub(crate) pointer: PointerState,
    /// Scale factor that was atomically committed alongside `hit_buttons` on the last
    /// `FrameStatus::Rendered` submission.
    pub(crate) committed_scale_factor: f64,
    /// Latest window scale factor observed from any render, pointer, or DPI event.
    pub(crate) window_scale_factor: f64,
    pub(crate) max_frame_text_bytes: usize,
    has_presented_frame: bool,
    pub(crate) occluded: bool,
    pub(crate) exit: AppExit,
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
            pointer: PointerState::default(),
            committed_scale_factor: 1.0,
            window_scale_factor: 1.0,
            max_frame_text_bytes,
            has_presented_frame: false,
            occluded: false,
            exit: AppExit::default(),
        }
    }

    pub fn is_hovering_button(&self) -> bool {
        self.pointer.hovered_button.is_some()
    }

    pub fn clear_pointer(&mut self) -> bool {
        self.pointer.clear()
    }

    pub fn record_error(&mut self, error: String) {
        self.exit.record(error);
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
    pub(crate) fn button_occurrence(&self, index: usize) -> Option<ButtonOccurrence> {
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

    fn prepare_candidate_frame<M>(
        &mut self,
        viewport: Size,
        observed_scale_factor: f64,
        mut measure_text: M,
        diag_out: &mut impl Write,
    ) -> Result<FrameSubmission, RenderStepOutcome>
    where
        M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
    {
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
            let candidate = self
                .component
                .migrate_and_prepare(
                    revision,
                    preserve,
                    viewport,
                    self.max_frame_text_bytes,
                    &mut measure_text,
                )
                .and_then(|(mut live, frame)| {
                    let hover = self
                        .pointer
                        .logical_position(observed_scale_factor)
                        .and_then(|(x, y)| frame.button_occurrence_at(x, y, next_generation));
                    let hover_idx = hover.as_ref().map(|(idx, _)| *idx);
                    let background = Color::from_rgba8(frame.window_background().0);
                    match frame.paint(hover_idx, None) {
                        Ok((list, buttons)) => Ok(FrameSubmission {
                            list,
                            background,
                            buttons,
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
                    write_diag_safe(diag_out, &format!("reload failed: {err}"));
                    self.pending = None;
                }
            }
        }
        let prepared = prepare_frame(
            &mut self.component,
            viewport,
            self.max_frame_text_bytes,
            measure_text,
        )
        .and_then(|frame| {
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
            let background = Color::from_rgba8(frame.window_background().0);
            match frame.paint(hovered_idx, pressed_idx) {
                Ok((list, buttons)) => Ok((list, background, buttons)),
                Err(err) => {
                    self.component.abandon_preparation();
                    Err(err)
                }
            }
        });
        match prepared {
            Ok((list, background, buttons)) => Ok(FrameSubmission {
                list,
                background,
                buttons,
                replacement: None,
            }),
            Err(err) => {
                if !self.has_presented_frame {
                    self.exit
                        .record(format!("initial frame evaluation failed: {err}"));
                    Err(RenderStepOutcome::ExitWithError)
                } else {
                    write_diag_safe(diag_out, &format!("frame evaluation error: {err}"));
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
        diag_out: &mut impl Write,
    ) -> RenderStepOutcome {
        match status {
            Ok(FrameStatus::Rendered) => {
                self.occluded = false;
                self.hit_buttons = candidate.buttons;
                let report = if let Some((component, painted_hover)) = candidate.replacement {
                    self.component = component;
                    self.generation = self
                        .generation
                        .checked_add(1)
                        .expect("reload generation counter overflow");
                    self.entry = self.pending.take().map(|revision| revision.entry);
                    self.pointer.pressed_button = None;
                    self.pointer.hovered_button = painted_hover;
                    self.component.commit_preparation()
                } else {
                    self.component.commit_preparation()
                };
                for err in &report.errors {
                    write_diag_safe(diag_out, &format!("action error: {err}"));
                }
                if candidate_scale_factor.is_finite() && candidate_scale_factor > 0.0 {
                    self.committed_scale_factor = candidate_scale_factor;
                }
                self.has_presented_frame = true;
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
        diag_out: &mut impl Write,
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
        diag_out: &mut impl Write,
    ) -> RenderStepOutcome
    where
        M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
        P: FnOnce(&DisplayList) -> Result<FrameStatus, String>,
    {
        let candidate =
            match self.prepare_candidate_frame(viewport, scale_factor, measure_text, diag_out) {
                Ok(built) => built,
                Err(outcome) => return outcome,
            };
        let status = present(&candidate.list);
        self.finish_present(candidate, scale_factor, status, diag_out)
    }

    pub fn on_mouse_pressed_at_scale(&mut self, scale_factor: f64) {
        let _ = self.sync_window_scale_factor(scale_factor);
        if self.is_scale_factor_pending() {
            self.pointer.pressed_button = None;
            return;
        }
        self.pointer.pressed_button = self.pointer.hovered_button.clone();
    }

    #[cfg(test)]
    pub(crate) fn on_mouse_pressed(&mut self) {
        self.on_mouse_pressed_at_scale(self.window_scale_factor);
    }

    pub fn on_mouse_released_at_scale(
        &mut self,
        scale_factor: f64,
        diag_out: &mut impl Write,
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
                    if let Err(err) =
                        self.component
                            .run_action_in_with_loops(owner, action, &loop_values)
                    {
                        write_diag_safe(diag_out, &format!("action error: {err}"));
                        return false;
                    }
                }
            }
        }
        true
    }

    #[cfg(test)]
    pub(crate) fn on_mouse_released(&mut self, diag_out: &mut impl Write) -> bool {
        self.on_mouse_released_at_scale(self.window_scale_factor, diag_out)
    }

    pub fn on_occlusion_changed(&mut self, now_occluded: bool) -> bool {
        let should_redraw = should_redraw_after_occlusion(self.occluded, now_occluded);
        self.occluded = now_occluded;
        should_redraw
    }
}

/// Host seam shared directly by production redraw loops and headless redraw tests.
pub trait RedrawHost {
    fn take_reload(&mut self, _diagnostics: &mut impl Write) -> Option<ReloadUpdate> {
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
    diag_out: &mut impl Write,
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

    let candidate = match coordinator.prepare_candidate_frame(
        viewport,
        scale_factor,
        |text, size, weight, width| host.measure_text(text, size, weight, width),
        diag_out,
    ) {
        Ok(built) => built,
        Err(outcome) => return (outcome, true),
    };

    // A newer result published during layout supersedes this candidate. Once handed to the
    // presenter a submission is in flight; later edits are handled by the next redraw.
    if candidate.replacement.is_some() {
        if let Some(latest) = host.take_reload(diag_out) {
            coordinator.abandon_candidate(candidate);
            coordinator.accept_reload(latest);
            return (RenderStepOutcome::Continue { needs_redraw: true }, true);
        }
    }
    let status = host.present_frame(&candidate.list, candidate.background, scale_factor);
    let outcome = coordinator.finish_present(candidate, scale_factor, status, diag_out);
    (outcome, true)
}
