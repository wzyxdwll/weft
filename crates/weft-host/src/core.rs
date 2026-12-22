//! Windowless host runtime core driving instantiation, drains, event delivery, ordered
//! non-fatal error reporting, `Stop`, handler panic catching, and watcher reloads (RFC 0010).

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::io;
use std::ops::Range;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::Arc;
#[cfg(test)]
use std::sync::Mutex;
use std::time::{Duration, Instant};

use weft_engine::{
    drive_window_redraw, FrameCoordinator, FrameStage as EngineStage, HostSetup, ImeEvent,
    KeyPress, LiveComponent, RedrawHost, ReloadUpdate, RenderStepOutcome, RuntimeError,
    RuntimeErrorBuffer, RuntimeErrorSink, TextQuery,
};
use weft_layout::Size;
use weft_render::{Color, DisplayList, FontWeight, FrameStatus};

use crate::dev::{WatchResult, Watcher};
use crate::queue::{EndOnDrop, SharedState};
use crate::{
    panic_payload_to_string, write_default_error, Context, Error, ErrorFlow, Event, FrameRecorder,
    FrameStage, FrameTiming, Program,
};

pub(crate) type EventHandler = Box<dyn FnMut(&Event, &mut Context)>;
pub(crate) type ErrorHandler = Box<dyn FnMut(&Error) -> ErrorFlow>;
pub(crate) type FrameHandler = Box<dyn FnMut(&FrameTiming)>;

/// The recorder shared with the renderer's observer. Every borrow ends before control leaves the
/// recorder.
pub(crate) type SharedRecorder = Rc<RefCell<FrameRecorder>>;

struct ErrorChannel {
    errors: RefCell<Vec<Error>>,
}

impl ErrorChannel {
    fn new() -> Self {
        Self {
            errors: RefCell::new(Vec::new()),
        }
    }

    fn push(&self, error: Error) {
        self.errors.borrow_mut().push(error);
    }

    fn into_vec(self) -> Vec<Error> {
        self.errors.into_inner()
    }
}

struct ChannelRuntimeSink<'a>(&'a ErrorChannel);

impl RuntimeErrorSink for ChannelRuntimeSink<'_> {
    fn report(&mut self, error: RuntimeError) {
        self.0.push(Error::Runtime(error));
    }
}

struct CoreRedrawHost<'a, H> {
    watcher: Option<&'a Watcher>,
    channel: &'a ErrorChannel,
    inner: &'a mut H,
    recorder: Option<&'a RefCell<FrameRecorder>>,
    /// The record of the frame that this redraw submitted.
    timing: Option<FrameTiming>,
}

impl<H: RedrawHost> CoreRedrawHost<'_, H> {
    fn record(&self, step: impl FnOnce(&mut FrameRecorder)) {
        if let Some(recorder) = self.recorder {
            step(&mut recorder.borrow_mut());
        }
    }

    /// Run a text call of the inner host, counted as `measure`.
    fn measured<T>(&mut self, call: impl FnOnce(&mut H) -> T) -> T {
        self.record(FrameRecorder::measure_begin);
        let result = call(self.inner);
        self.record(FrameRecorder::measure_end);
        result
    }
}

impl<H: RedrawHost> TextQuery for CoreRedrawHost<'_, H> {
    fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
        self.measured(|inner| inner.line_width(text, font_size, weight))
    }

    fn line_caret_x(&mut self, text: &str, font_size: f32, weight: FontWeight, byte: usize) -> f32 {
        self.measured(|inner| inner.line_caret_x(text, font_size, weight, byte))
    }

    fn line_boundary_at(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        x: f32,
    ) -> Option<usize> {
        self.measured(|inner| inner.line_boundary_at(text, font_size, weight, x))
    }

    fn line_spans(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        range: Range<usize>,
    ) -> Vec<(f32, f32)> {
        self.measured(|inner| inner.line_spans(text, font_size, weight, range))
    }
}

impl<H: RedrawHost> RedrawHost for CoreRedrawHost<'_, H> {
    fn take_reload(&mut self) -> Option<ReloadUpdate> {
        // It can run between painting and presentation.
        self.record(FrameRecorder::pause);
        if let Some(result) = self.watcher.and_then(Watcher::take) {
            return Some(match result {
                Ok(revision) => ReloadUpdate::Ready(revision),
                Err(load_error) => {
                    self.channel.push(Error::Watch(load_error));
                    ReloadUpdate::Invalidated
                }
            });
        }
        self.inner.take_reload()
    }

    fn poll_device_health(&mut self) -> Result<bool, String> {
        self.inner.poll_device_health()
    }

    fn measure_text(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        max_width: Option<f32>,
    ) -> Size {
        self.measured(|inner| inner.measure_text(text, font_size, weight, max_width))
    }

    fn stage_started(&mut self, stage: EngineStage) {
        self.record(|recorder| {
            recorder.stage(match stage {
                EngineStage::Prepare => FrameStage::Prepare,
                EngineStage::Layout => FrameStage::Layout,
                EngineStage::Paint => FrameStage::Paint,
            })
        });
        self.inner.stage_started(stage);
    }

    fn present_frame(
        &mut self,
        display_list: &DisplayList,
        background: Color,
        scale_factor: f64,
    ) -> Result<FrameStatus, String> {
        self.record(FrameRecorder::pause);
        let status = self
            .inner
            .present_frame(display_list, background, scale_factor);
        let submitted = matches!(status, Ok(FrameStatus::Rendered));
        self.timing = self
            .recorder
            .and_then(|recorder| recorder.borrow_mut().finish(submitted));
        status
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReloadReceiveOutcome {
    Updated,
    None,
    Exit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WakeOutcome {
    Continue { needs_redraw: bool },
    Exit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepOutcome {
    Continue,
    Exit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct KeyStepOutcome {
    pub(crate) step: StepOutcome,
    pub(crate) consumed: bool,
    pub(crate) needs_redraw: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ImeStepOutcome {
    pub(crate) step: StepOutcome,
    pub(crate) needs_redraw: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RenderOutcome {
    Continue {
        needs_redraw: bool,
        sync_cursor: bool,
        frame_submitted: bool,
        new_component_name: Option<String>,
    },
    Exit,
}

pub(crate) struct HostCore {
    coordinator: FrameCoordinator,
    shared: Arc<SharedState>,
    end_guard: EndOnDrop,
    event_handlers: HashMap<String, EventHandler>,
    error_handler: Option<ErrorHandler>,
    frame_handler: Option<FrameHandler>,
    /// Present exactly when there is a frame handler, so that no clock is read without one.
    recorder: Option<SharedRecorder>,
    watcher: Option<Watcher>,
    exit_error: Option<Error>,
    #[cfg(test)]
    default_error_sink: Option<Arc<Mutex<Vec<u8>>>>,
}

impl HostCore {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start(
        program: Program,
        setup: HostSetup,
        watch_sources: bool,
        shared: Arc<SharedState>,
        end_guard: EndOnDrop,
        event_handlers: HashMap<String, EventHandler>,
        error_handler: Option<ErrorHandler>,
        #[cfg(test)] default_error_sink: Option<Arc<Mutex<Vec<u8>>>>,
    ) -> Result<Self, Error> {
        // Step 3: root instance creation.
        let coordinator = if watch_sources {
            FrameCoordinator::from_revision_with_host(program.into_revision(), setup)
                .map_err(Error::Fatal)?
        } else {
            let (executable, component_id) = program.into_executable_and_root();
            LiveComponent::new_with_host(executable, component_id, setup)
                .map(FrameCoordinator::new)
                .map_err(Error::Fatal)?
        };

        // Step 4: publish the current schema to the shared state.
        let (schema_prog, schema_root) = coordinator.current_schema();
        shared.publish_schema(schema_prog, schema_root);

        let mut core = Self {
            coordinator,
            shared,
            end_guard,
            event_handlers,
            error_handler,
            frame_handler: None,
            recorder: None,
            watcher: None,
            exit_error: None,
            #[cfg(test)]
            default_error_sink,
        };

        // Step 5: the first drain, reporting its failures.
        let _ = core.drain_writes();

        Ok(core)
    }

    pub(crate) fn set_watcher(&mut self, watcher: Watcher) {
        self.watcher = Some(watcher);
    }

    /// Time the submitted frames and report each one to `handler`.
    pub(crate) fn set_frame_handler(&mut self, handler: FrameHandler) {
        let origin = Instant::now();
        self.set_frame_clock(move || origin.elapsed());
        self.frame_handler = Some(handler);
    }

    /// Replace the recorder with one that reads `clock`.
    pub(crate) fn set_frame_clock(&mut self, clock: impl FnMut() -> Duration + 'static) {
        self.recorder = Some(Rc::new(RefCell::new(FrameRecorder::new(clock))));
    }

    /// A handle to the recorder for the renderer's observer.
    pub(crate) fn frame_recorder(&self) -> Option<SharedRecorder> {
        self.recorder.clone()
    }

    pub(crate) fn coordinator(&self) -> &FrameCoordinator {
        &self.coordinator
    }

    pub(crate) fn coordinator_mut(&mut self) -> &mut FrameCoordinator {
        &mut self.coordinator
    }

    pub(crate) fn component_name(&self) -> &str {
        self.coordinator.component_name()
    }

    pub(crate) fn is_exiting(&self) -> bool {
        self.exit_error.is_some()
    }

    pub(crate) fn is_exit_requested(&self) -> bool {
        self.shared.is_exit_requested()
    }

    pub(crate) fn should_exit(&self) -> bool {
        self.is_exiting() || self.is_exit_requested()
    }

    pub(crate) fn record_error(&mut self, error: Error) {
        self.exit_error.get_or_insert(error);
    }

    fn sync_schema(&self) {
        let (prev_prog, prev_comp) = self.shared.current_schema();
        let (next_prog, next_comp) = self.coordinator.current_schema();
        if !Arc::ptr_eq(&prev_prog, &next_prog) || prev_comp != next_comp {
            self.shared.publish_schema(next_prog, next_comp);
        }
    }

    fn deliver_events(&mut self, events: Vec<Event>) -> bool {
        for event in events {
            let Some(handler) = self.event_handlers.get_mut(event.name()) else {
                continue;
            };
            let mut cx = Context::new(Arc::clone(&self.shared));
            let result = catch_unwind(AssertUnwindSafe(|| {
                handler(&event, &mut cx);
            }));
            if let Err(payload) = result {
                let message = panic_payload_to_string(payload);
                self.record_error(Error::Fatal(format!(
                    "event handler for `{}` panicked: {message}",
                    event.name()
                )));
                return false;
            }
        }
        true
    }

    fn deliver_timing(&mut self, timing: &FrameTiming) -> bool {
        let Some(handler) = self.frame_handler.as_mut() else {
            return true;
        };
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| handler(timing))) {
            let message = panic_payload_to_string(payload);
            self.record_error(Error::Fatal(format!("frame handler panicked: {message}")));
            return false;
        }
        true
    }

    pub(crate) fn report_errors(&mut self, errors: impl IntoIterator<Item = Error>) -> bool {
        for error in errors {
            if let Some(handler) = self.error_handler.as_mut() {
                let result = catch_unwind(AssertUnwindSafe(|| handler(&error)));
                match result {
                    Ok(ErrorFlow::Continue) => {}
                    Ok(ErrorFlow::Stop) => {
                        self.record_error(error);
                        return false;
                    }
                    Err(payload) => {
                        let message = panic_payload_to_string(payload);
                        self.record_error(Error::Fatal(format!(
                            "error handler panicked: {message}"
                        )));
                        return false;
                    }
                }
            } else {
                self.print_default_error(&error);
            }
        }
        true
    }

    fn print_default_error(&self, error: &Error) {
        #[cfg(test)]
        if let Some(sink) = &self.default_error_sink {
            let mut guard = sink.lock().unwrap_or_else(|e| e.into_inner());
            write_default_error(error, &mut *guard);
            return;
        }
        let mut stderr = io::stderr().lock();
        write_default_error(error, &mut stderr);
    }

    pub(crate) fn drain_writes(&mut self) -> Result<bool, ()> {
        let writes = self.shared.drain();
        if writes.is_empty() {
            return Ok(false);
        }
        let mut buf = RuntimeErrorBuffer::new();
        let applied = self.coordinator.apply_host_writes(writes, &mut buf);
        if !buf.is_empty() && !self.report_errors(buf.into_vec().into_iter().map(Error::Runtime)) {
            return Err(());
        }
        Ok(applied)
    }

    pub(crate) fn accept_watch_result(&mut self, result: WatchResult) -> ReloadReceiveOutcome {
        if self.is_exiting() {
            return ReloadReceiveOutcome::Exit;
        }
        match result {
            Ok(revision) => {
                self.coordinator
                    .accept_reload(ReloadUpdate::Ready(revision));
                ReloadReceiveOutcome::Updated
            }
            Err(load_error) => {
                self.coordinator.accept_reload(ReloadUpdate::Invalidated);
                if !self.report_errors(std::iter::once(Error::Watch(load_error))) {
                    return ReloadReceiveOutcome::Exit;
                }
                ReloadReceiveOutcome::Updated
            }
        }
    }

    pub(crate) fn receive_reload(&mut self) -> ReloadReceiveOutcome {
        if self.is_exiting() {
            return ReloadReceiveOutcome::Exit;
        }
        if let Some(result) = self.watcher.as_ref().and_then(Watcher::take) {
            return self.accept_watch_result(result);
        }
        ReloadReceiveOutcome::None
    }

    pub(crate) fn on_wake(&mut self) -> WakeOutcome {
        if self.should_exit() {
            return WakeOutcome::Exit;
        }
        match self.drain_writes() {
            Ok(applied) => {
                if self.should_exit() {
                    WakeOutcome::Exit
                } else {
                    WakeOutcome::Continue {
                        needs_redraw: applied,
                    }
                }
            }
            Err(()) => WakeOutcome::Exit,
        }
    }

    pub(crate) fn on_mouse_pressed(
        &mut self,
        scale_factor: f64,
        text_query: &mut dyn TextQuery,
    ) -> StepOutcome {
        if self.is_exiting() {
            return StepOutcome::Exit;
        }
        // Step 1: buffer any refresh evaluation errors.
        let mut buf = RuntimeErrorBuffer::new();
        self.coordinator
            .on_mouse_pressed_at_scale(scale_factor, text_query, &mut buf);

        // Step 2: take any queued events and deliver them in order.
        let events = self.coordinator.take_host_events();
        if !self.deliver_events(events) {
            return StepOutcome::Exit;
        }

        // Step 3: report the buffered errors in order.
        if !self.report_errors(buf.into_vec().into_iter().map(Error::Runtime)) {
            return StepOutcome::Exit;
        }

        if self.is_exit_requested() {
            return StepOutcome::Exit;
        }

        // Step 4: drain queued host writes.
        if self.drain_writes().is_err() || self.is_exit_requested() {
            return StepOutcome::Exit;
        }

        // Step 5: caller redraws.
        StepOutcome::Continue
    }

    pub(crate) fn on_mouse_released(&mut self, scale_factor: f64) -> StepOutcome {
        if self.is_exiting() {
            return StepOutcome::Exit;
        }
        // Step 1: buffer the action's errors.
        let mut buf = RuntimeErrorBuffer::new();
        let _ = self
            .coordinator
            .on_mouse_released_at_scale(scale_factor, &mut buf);

        // Step 2: take its events and deliver them in order.
        let events = self.coordinator.take_host_events();
        if !self.deliver_events(events) {
            return StepOutcome::Exit;
        }

        // Step 3: report the buffered errors in order.
        if !self.report_errors(buf.into_vec().into_iter().map(Error::Runtime)) {
            return StepOutcome::Exit;
        }

        if self.is_exit_requested() {
            return StepOutcome::Exit;
        }

        // Step 4: drain queued host writes.
        if self.drain_writes().is_err() || self.is_exit_requested() {
            return StepOutcome::Exit;
        }

        // Step 5: caller redraws.
        StepOutcome::Continue
    }

    pub(crate) fn on_key_pressed(&mut self, key: &KeyPress) -> KeyStepOutcome {
        if self.is_exiting() {
            return KeyStepOutcome {
                step: StepOutcome::Exit,
                consumed: false,
                needs_redraw: false,
            };
        }
        // Step 1: buffer the action's errors.
        let mut buf = RuntimeErrorBuffer::new();
        let outcome = self.coordinator.on_key_pressed(key, &mut buf);

        // Step 2: take its events and deliver them in order.
        let events = self.coordinator.take_host_events();
        if !self.deliver_events(events) {
            return KeyStepOutcome {
                step: StepOutcome::Exit,
                consumed: outcome.consumed,
                needs_redraw: false,
            };
        }

        // Step 3: report the buffered errors in order.
        if !self.report_errors(buf.into_vec().into_iter().map(Error::Runtime)) {
            return KeyStepOutcome {
                step: StepOutcome::Exit,
                consumed: outcome.consumed,
                needs_redraw: false,
            };
        }

        // Step 4: check the exit request.
        if self.is_exit_requested() {
            return KeyStepOutcome {
                step: StepOutcome::Exit,
                consumed: outcome.consumed,
                needs_redraw: false,
            };
        }

        // Step 5: drain queued host writes.
        let drained_applied = match self.drain_writes() {
            Ok(applied) => applied,
            Err(()) => {
                return KeyStepOutcome {
                    step: StepOutcome::Exit,
                    consumed: outcome.consumed,
                    needs_redraw: false,
                };
            }
        };
        if self.is_exit_requested() {
            return KeyStepOutcome {
                step: StepOutcome::Exit,
                consumed: outcome.consumed,
                needs_redraw: false,
            };
        }

        KeyStepOutcome {
            step: StepOutcome::Continue,
            consumed: outcome.consumed,
            needs_redraw: outcome.needs_redraw || drained_applied,
        }
    }

    pub(crate) fn on_ime_event(&mut self, event: &ImeEvent) -> ImeStepOutcome {
        if self.is_exiting() {
            return ImeStepOutcome {
                step: StepOutcome::Exit,
                needs_redraw: false,
            };
        }
        // Step 1: buffer any refresh or commit action errors.
        let mut buf = RuntimeErrorBuffer::new();
        let engine_needs_redraw = self.coordinator.on_ime_event(event, &mut buf);

        // Step 2: take queued events and deliver them in order.
        let events = self.coordinator.take_host_events();
        if !self.deliver_events(events) {
            return ImeStepOutcome {
                step: StepOutcome::Exit,
                needs_redraw: false,
            };
        }

        // Step 3: report the buffered errors in order.
        if !self.report_errors(buf.into_vec().into_iter().map(Error::Runtime)) {
            return ImeStepOutcome {
                step: StepOutcome::Exit,
                needs_redraw: false,
            };
        }

        // Step 4: check the exit request.
        if self.is_exit_requested() {
            return ImeStepOutcome {
                step: StepOutcome::Exit,
                needs_redraw: false,
            };
        }

        // Step 5: drain queued host writes.
        let drained_applied = match self.drain_writes() {
            Ok(applied) => applied,
            Err(()) => {
                return ImeStepOutcome {
                    step: StepOutcome::Exit,
                    needs_redraw: false,
                };
            }
        };
        if self.is_exit_requested() {
            return ImeStepOutcome {
                step: StepOutcome::Exit,
                needs_redraw: false,
            };
        }

        ImeStepOutcome {
            step: StepOutcome::Continue,
            needs_redraw: engine_needs_redraw || drained_applied,
        }
    }

    pub(crate) fn render_frame<H: RedrawHost>(
        &mut self,
        scale_factor: f64,
        phys_width: u32,
        phys_height: u32,
        host: &mut H,
    ) -> RenderOutcome {
        if self.is_exiting() {
            return RenderOutcome::Exit;
        }
        let prior_name = self
            .coordinator
            .has_pending_reload()
            .then(|| self.coordinator.component_name().to_owned());
        let prev_frame_seq = self.coordinator.submitted_frame_seq();

        let channel = ErrorChannel::new();
        let (outcome, sync_cursor, timing) = {
            let mut redraw_host = CoreRedrawHost {
                watcher: self.watcher.as_ref(),
                channel: &channel,
                inner: host,
                recorder: self.recorder.as_deref(),
                timing: None,
            };
            let mut sink = ChannelRuntimeSink(&channel);
            redraw_host.record(FrameRecorder::begin);
            let (outcome, sync_cursor) = drive_window_redraw(
                &mut self.coordinator,
                scale_factor,
                phys_width,
                phys_height,
                &mut redraw_host,
                &mut sink,
            );
            (outcome, sync_cursor, redraw_host.timing)
        };
        let frame_submitted = self.coordinator.submitted_frame_seq() != prev_frame_seq;

        // Publish the schema immediately after a committed reload so on_mount handlers and
        // background threads check against the newly committed generation.
        self.sync_schema();

        let new_component_name = prior_name
            .as_deref()
            .is_some_and(|name| name != self.coordinator.component_name())
            .then(|| self.coordinator.component_name().to_owned());

        // Steps 1-3: deliver hook events, then report buffered errors in order.
        let events = self.coordinator.take_host_events();
        let errors = channel.into_vec();
        if !self.deliver_events(events) {
            return RenderOutcome::Exit;
        }
        if !self.report_errors(errors) {
            return RenderOutcome::Exit;
        }

        let outcome_needs_redraw = match outcome {
            RenderStepOutcome::Continue { needs_redraw } => needs_redraw,
            RenderStepOutcome::ExitWithError => {
                if let Some(err) = self.coordinator.recorded_error() {
                    self.record_error(Error::Fatal(err.to_owned()));
                }
                return RenderOutcome::Exit;
            }
        };

        if self.is_exit_requested() {
            return RenderOutcome::Exit;
        }

        // The frame handler runs before the drain, which then applies what it queued.
        if let Some(timing) = timing {
            if !self.deliver_timing(&timing) || self.is_exit_requested() {
                return RenderOutcome::Exit;
            }
        }

        // Step 4: drain queued host writes outside drive_window_redraw.
        let drained_applied = match self.drain_writes() {
            Ok(applied) => applied,
            Err(()) => return RenderOutcome::Exit,
        };

        if self.is_exit_requested() {
            return RenderOutcome::Exit;
        }

        RenderOutcome::Continue {
            needs_redraw: outcome_needs_redraw || drained_applied,
            sync_cursor,
            frame_submitted,
            new_component_name,
        }
    }

    #[cfg(test)]
    pub(crate) fn render<H: RedrawHost>(
        &mut self,
        scale_factor: f64,
        phys_width: u32,
        phys_height: u32,
        host: &mut H,
    ) -> RenderOutcome {
        if self.receive_reload() == ReloadReceiveOutcome::Exit {
            return RenderOutcome::Exit;
        }
        self.render_frame(scale_factor, phys_width, phys_height, host)
    }

    pub(crate) fn finish(mut self, event_loop: Result<(), impl fmt::Display>) -> Result<(), Error> {
        // Stop watcher first so no background poll runs after teardown.
        drop(self.watcher.take());
        // Drop any remaining undelivered events and end the shared state (releasing queued writes).
        let _ = self.coordinator.take_host_events();
        drop(self.end_guard);
        if let Some(err) = self.exit_error {
            return Err(err);
        }
        self.coordinator.finish(event_loop).map_err(Error::Fatal)
    }
}

#[cfg(test)]
pub(crate) fn delegate_text_queries_through_core_host<H: RedrawHost>(
    inner: &mut H,
    text: &str,
    font_size: f32,
    weight: FontWeight,
    byte: usize,
    x: f32,
    range: Range<usize>,
) -> (f32, f32, Option<usize>, Vec<(f32, f32)>) {
    let channel = ErrorChannel::new();
    let mut host = CoreRedrawHost {
        watcher: None,
        channel: &channel,
        inner,
        recorder: None,
        timing: None,
    };
    let w = host.line_width(text, font_size, weight);
    let cx = host.line_caret_x(text, font_size, weight, byte);
    let boundary = host.line_boundary_at(text, font_size, weight, x);
    let spans = host.line_spans(text, font_size, weight, range);
    (w, cx, boundary, spans)
}
