//! Native window, winit event loop, GPU presentation, X11 display validation, and guarded
//! startup sequence (RFC 0010).

use std::collections::HashMap;
use std::io;
use std::ops::Range;
use std::sync::Arc;

use weft_engine::{
    HostSetup, ImeEvent, Key as EngineKey, KeyPress, Modifiers as EngineModifiers, PointerCursor,
    RedrawHost, TextQuery, WheelDelta,
};
use weft_layout::{Rect, Size};
use weft_render::{
    run_with_suppressed_panic_hook, Color, DisplayList, FontWeight, FrameStatus, GpuWindowRenderer,
    RenderStage, TextEngine,
};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize, PhysicalSize};
use winit::event::{ElementState, Ime as WinitIme, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key as WinitKey, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Window, WindowAttributes, WindowId};

use crate::core::{
    ErrorHandler, EventHandler, FrameHandler, HostCore, ReloadReceiveOutcome, RenderOutcome,
    SharedRecorder, StepOutcome, WakeOutcome,
};
use crate::dev::ProjectWatch;
use crate::queue::{EndOnDrop, SharedState};
use crate::{write_line_safe, Error, FrameStage, Program};

#[derive(Debug, Clone, Copy)]
enum AppEvent {
    DeviceHealthChanged,
    SourceChanged,
    HostWake,
}

/// Default initial logical window size `(width, height)` in logical pixels.
pub const DEFAULT_INNER_SIZE: (f64, f64) = (560.0, 380.0);

struct TextEngineQuery<'a>(&'a mut Option<TextEngine>);

impl TextQuery for TextEngineQuery<'_> {
    fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
        match self.0.as_mut() {
            Some(te) => te.line_width(text, font_size, weight),
            None => 0.0,
        }
    }

    fn line_caret_x(&mut self, text: &str, font_size: f32, weight: FontWeight, byte: usize) -> f32 {
        match self.0.as_mut() {
            Some(te) => te.line_caret_x(text, font_size, weight, byte),
            None => 0.0,
        }
    }

    fn line_boundary_at(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        x: f32,
    ) -> Option<usize> {
        match self.0.as_mut() {
            Some(te) => te.line_boundary_at(text, font_size, weight, x),
            None => None,
        }
    }

    fn line_spans(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        range: Range<usize>,
    ) -> Vec<(f32, f32)> {
        match self.0.as_mut() {
            Some(te) => te.line_spans(text, font_size, weight, range),
            None => Vec::new(),
        }
    }
}

struct GpuSurfaceHost<'a> {
    renderer: &'a mut Option<GpuWindowRenderer>,
    text_engine: &'a mut Option<TextEngine>,
    /// Receives the renderer's stages while frames are timed.
    recorder: Option<SharedRecorder>,
}

impl TextQuery for GpuSurfaceHost<'_> {
    fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
        TextEngineQuery(self.text_engine).line_width(text, font_size, weight)
    }

    fn line_caret_x(&mut self, text: &str, font_size: f32, weight: FontWeight, byte: usize) -> f32 {
        TextEngineQuery(self.text_engine).line_caret_x(text, font_size, weight, byte)
    }

    fn line_boundary_at(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        x: f32,
    ) -> Option<usize> {
        TextEngineQuery(self.text_engine).line_boundary_at(text, font_size, weight, x)
    }

    fn line_spans(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        range: Range<usize>,
    ) -> Vec<(f32, f32)> {
        TextEngineQuery(self.text_engine).line_spans(text, font_size, weight, range)
    }
}

impl RedrawHost for GpuSurfaceHost<'_> {
    fn poll_device_health(&mut self) -> Result<bool, String> {
        match self.renderer.as_mut() {
            Some(r) => r.poll_device_health(),
            None => Ok(false),
        }
    }

    fn measure_text(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        max_width: Option<f32>,
    ) -> Size {
        match self.text_engine.as_mut() {
            Some(te) => te.measure(text, font_size, weight, max_width),
            None => Size {
                width: 0.0,
                height: 0.0,
            },
        }
    }

    fn present_frame(
        &mut self,
        display_list: &DisplayList,
        background: Color,
        scale_factor: f64,
    ) -> Result<FrameStatus, String> {
        match (self.renderer.as_mut(), self.text_engine.as_mut()) {
            (Some(r), Some(te)) => {
                let mut observe = self.recorder.as_ref().map(|recorder| {
                    |stage| {
                        recorder.borrow_mut().stage(match stage {
                            RenderStage::Acquire => FrameStage::Acquire,
                            RenderStage::Encode => FrameStage::Encode,
                            RenderStage::Submit => FrameStage::Submit,
                            RenderStage::Present => FrameStage::Present,
                        });
                    }
                });
                let observer = observe
                    .as_mut()
                    .map(|observe| observe as &mut dyn FnMut(RenderStage));
                r.render_frame(display_list, te, background, scale_factor, observer)
            }
            (None, _) => Err("GPU renderer not initialized".to_string()),
            (_, None) => Err("text engine not initialized".to_string()),
        }
    }
}

/// Map the engine's [`PointerCursor`] to winit's [`CursorIcon`] (RFC 0011).
pub(crate) fn cursor_icon_for(cursor: PointerCursor) -> CursorIcon {
    match cursor {
        PointerCursor::Default => CursorIcon::Default,
        PointerCursor::Pointer => CursorIcon::Pointer,
        PointerCursor::Text => CursorIcon::Text,
    }
}

/// Remembers the last cursor applied to the native window so `set_cursor` is called only when
/// the cursor changes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CursorTracker {
    current: CursorIcon,
}

impl Default for CursorTracker {
    fn default() -> Self {
        Self {
            current: CursorIcon::Default,
        }
    }
}

impl CursorTracker {
    pub(crate) fn update(&mut self, wanted: PointerCursor) -> Option<CursorIcon> {
        let icon = cursor_icon_for(wanted);
        if icon != self.current {
            self.current = icon;
            Some(icon)
        } else {
            None
        }
    }
}

/// Window-level IME call emitted by [`ImeWindowController`] so windowless tests can verify
/// exact `winit::window::Window` IME actions without opening a window (RFC 0011 IME).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ImeWindowCall {
    SetAllowed(bool),
    SetCursorArea(Rect),
}

/// Windowless state machine deciding `set_ime_allowed` and `set_ime_cursor_area` calls from
/// engine reports, platform `Enabled`/`Disabled` events, submitted frames, and committed scale
/// factors (RFC 0011 IME).
#[derive(Debug, Clone, Default)]
pub(crate) struct ImeWindowController {
    allowed: bool,
    platform_enabled: bool,
    last_sent_area: Option<Rect>,
    last_sent_scale_factor: Option<f64>,
}

impl ImeWindowController {
    /// Initialize window IME state at window creation: disallow IME and remember it.
    pub(crate) fn on_window_created(&mut self) -> ImeWindowCall {
        self.allowed = false;
        self.platform_enabled = false;
        self.last_sent_area = None;
        self.last_sent_scale_factor = None;
        ImeWindowCall::SetAllowed(false)
    }

    fn sync_allowance(
        &mut self,
        end_requested: bool,
        ime_wanted: bool,
        calls: &mut Vec<ImeWindowCall>,
    ) {
        if end_requested {
            calls.push(ImeWindowCall::SetAllowed(false));
            self.allowed = false;
            if ime_wanted {
                calls.push(ImeWindowCall::SetAllowed(true));
                self.allowed = true;
            }
        }
        if ime_wanted != self.allowed {
            calls.push(ImeWindowCall::SetAllowed(ime_wanted));
            self.allowed = ime_wanted;
        }
    }

    /// Decide IME calls after any handled non-IME event (keys, presses, releases).
    pub(crate) fn sync_after_event(
        &mut self,
        end_requested: bool,
        ime_wanted: bool,
    ) -> Vec<ImeWindowCall> {
        let mut calls = Vec::new();
        self.sync_allowance(end_requested, ime_wanted, &mut calls);
        calls
    }

    /// Decide IME calls after handling a translated [`ImeEvent`].
    pub(crate) fn sync_after_ime_event(
        &mut self,
        event: &ImeEvent,
        end_requested: bool,
        ime_wanted: bool,
        cursor_area: Option<Rect>,
        committed_scale_factor: f64,
    ) -> Vec<ImeWindowCall> {
        let mut calls = Vec::new();
        self.sync_allowance(end_requested, ime_wanted, &mut calls);
        match event {
            ImeEvent::Enabled => {
                self.platform_enabled = true;
                if let Some(area) = cursor_area {
                    calls.push(ImeWindowCall::SetCursorArea(area));
                    self.last_sent_area = Some(area);
                    self.last_sent_scale_factor = Some(committed_scale_factor);
                } else {
                    self.last_sent_area = None;
                    self.last_sent_scale_factor = None;
                }
            }
            ImeEvent::Disabled => {
                self.platform_enabled = false;
                self.last_sent_area = None;
                self.last_sent_scale_factor = None;
            }
            ImeEvent::Preedit { .. } | ImeEvent::Commit(_) => {}
        }
        calls
    }

    /// Decide IME calls after a submitted (`FrameStatus::Rendered`) frame.
    pub(crate) fn sync_after_submitted_frame(
        &mut self,
        end_requested: bool,
        ime_wanted: bool,
        cursor_area: Option<Rect>,
        committed_scale_factor: f64,
    ) -> Vec<ImeWindowCall> {
        let mut calls = Vec::new();
        self.sync_allowance(end_requested, ime_wanted, &mut calls);
        if self.platform_enabled {
            if let Some(area) = cursor_area {
                let area_changed = self.last_sent_area != Some(area);
                let scale_changed = self
                    .last_sent_scale_factor
                    .is_none_or(|prev| (committed_scale_factor - prev).abs() > f64::EPSILON);
                if area_changed || scale_changed {
                    calls.push(ImeWindowCall::SetCursorArea(area));
                    self.last_sent_area = Some(area);
                    self.last_sent_scale_factor = Some(committed_scale_factor);
                }
            }
        }
        calls
    }
}

fn apply_ime_call(window: &Window, call: ImeWindowCall) {
    match call {
        ImeWindowCall::SetAllowed(allowed) => window.set_ime_allowed(allowed),
        ImeWindowCall::SetCursorArea(rect) => window.set_ime_cursor_area(
            LogicalPosition::new(f64::from(rect.x), f64::from(rect.y)),
            LogicalSize::new(f64::from(rect.width), f64::from(rect.height)),
        ),
    }
}

struct WeftApp {
    core: HostCore,
    proxy: EventLoopProxy<AppEvent>,
    window: Option<Arc<Window>>,
    renderer: Option<GpuWindowRenderer>,
    text_engine: Option<TextEngine>,
    custom_title: Option<String>,
    inner_size: (f64, f64),
    exit_on_escape: bool,
    modifiers: ModifiersState,
    cursor: CursorTracker,
    ime: ImeWindowController,
}

impl WeftApp {
    fn new(
        core: HostCore,
        proxy: EventLoopProxy<AppEvent>,
        custom_title: Option<String>,
        inner_size: (f64, f64),
        exit_on_escape: bool,
    ) -> Self {
        Self {
            core,
            proxy,
            window: None,
            renderer: None,
            text_engine: None,
            custom_title,
            inner_size,
            exit_on_escape,
            modifiers: ModifiersState::empty(),
            cursor: CursorTracker::default(),
            ime: ImeWindowController::default(),
        }
    }

    fn sync_cursor(&mut self) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        if let Some(icon) = self.cursor.update(self.core.coordinator().pointer_cursor()) {
            window.set_cursor(icon);
        }
    }

    fn apply_ime_calls(&self, calls: Vec<ImeWindowCall>) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        for call in calls {
            apply_ime_call(window, call);
        }
    }

    fn sync_ime_after_event(&mut self) {
        let end_requested = self.core.coordinator_mut().take_ime_end_request();
        let ime_wanted = self.core.coordinator().ime_wanted();
        let calls = self.ime.sync_after_event(end_requested, ime_wanted);
        self.apply_ime_calls(calls);
    }

    fn sync_ime_after_ime_event(&mut self, event: &ImeEvent) {
        let end_requested = self.core.coordinator_mut().take_ime_end_request();
        let ime_wanted = self.core.coordinator().ime_wanted();
        let cursor_area = self.core.coordinator().ime_cursor_area();
        let scale_factor = self.core.coordinator().committed_scale_factor();
        let calls = self.ime.sync_after_ime_event(
            event,
            end_requested,
            ime_wanted,
            cursor_area,
            scale_factor,
        );
        self.apply_ime_calls(calls);
    }

    fn sync_ime_after_submitted_frame(&mut self) {
        let end_requested = self.core.coordinator_mut().take_ime_end_request();
        let ime_wanted = self.core.coordinator().ime_wanted();
        let cursor_area = self.core.coordinator().ime_cursor_area();
        let scale_factor = self.core.coordinator().committed_scale_factor();
        let calls = self.ime.sync_after_submitted_frame(
            end_requested,
            ime_wanted,
            cursor_area,
            scale_factor,
        );
        self.apply_ime_calls(calls);
    }

    fn handle_device_health(&mut self, event_loop: &ActiveEventLoop) -> bool {
        if let Some(renderer) = self.renderer.as_mut() {
            match renderer.poll_device_health() {
                Ok(true) => {
                    if let Some(window) = self.window.as_ref() {
                        window.request_redraw();
                    }
                    return true;
                }
                Ok(false) => {}
                Err(err) => {
                    self.core.record_error(Error::Fatal(err));
                    event_loop.exit();
                    return true;
                }
            }
        }
        false
    }

    fn render(&mut self, event_loop: &ActiveEventLoop) {
        if self.core.is_exiting() {
            event_loop.exit();
            return;
        }
        if self.core.receive_reload() == ReloadReceiveOutcome::Exit {
            event_loop.exit();
            return;
        }
        let Some(window) = self.window.as_ref().map(Arc::clone) else {
            let _ = self.handle_device_health(event_loop);
            return;
        };
        let scale_factor = window.scale_factor();
        let phys = window.inner_size();

        let mut host = GpuSurfaceHost {
            renderer: &mut self.renderer,
            text_engine: &mut self.text_engine,
            recorder: self.core.frame_recorder(),
        };
        let outcome = self
            .core
            .render_frame(scale_factor, phys.width, phys.height, &mut host);
        if let Some(text_engine) = self.text_engine.as_mut() {
            text_engine.end_frame();
        }
        match outcome {
            RenderOutcome::Continue {
                needs_redraw,
                sync_cursor,
                frame_submitted,
                new_component_name,
            } => {
                if self.custom_title.is_none() {
                    if let Some(name) = new_component_name {
                        window.set_title(&format!("Weft — {name}"));
                    }
                }
                if frame_submitted {
                    self.sync_ime_after_submitted_frame();
                }
                if sync_cursor {
                    self.sync_cursor();
                }
                if needs_redraw {
                    window.request_redraw();
                }
            }
            RenderOutcome::Exit => {
                event_loop.exit();
            }
        }
    }

    fn clear_pointer_state(&mut self) {
        let changed = self.core.coordinator_mut().clear_pointer();
        self.sync_cursor();
        if changed {
            if let Some(window) = self.window.as_ref() {
                window.request_redraw();
            }
        }
    }
}

impl ApplicationHandler<AppEvent> for WeftApp {
    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppEvent) {
        if self.core.should_exit() {
            event_loop.exit();
            return;
        }
        match event {
            AppEvent::SourceChanged => match self.core.receive_reload() {
                ReloadReceiveOutcome::Updated => {
                    if let Some(window) = &self.window {
                        window.request_redraw();
                    }
                }
                ReloadReceiveOutcome::None => {}
                ReloadReceiveOutcome::Exit => {
                    event_loop.exit();
                }
            },
            AppEvent::DeviceHealthChanged => {
                let _ = self.handle_device_health(event_loop);
            }
            AppEvent::HostWake => match self.core.on_wake() {
                WakeOutcome::Continue { needs_redraw } => {
                    if needs_redraw {
                        if let Some(window) = &self.window {
                            window.request_redraw();
                        }
                    }
                }
                WakeOutcome::Exit => {
                    event_loop.exit();
                }
            },
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.core.should_exit() {
            event_loop.exit();
            return;
        }
        if self.window.is_some() {
            return;
        }
        let title = self
            .custom_title
            .clone()
            .unwrap_or_else(|| format!("Weft — {}", self.core.component_name()));
        let (logical_w, logical_h) = self.inner_size;
        let wake_proxy = self.proxy.clone();
        let display_handle = event_loop.owned_display_handle();
        let startup = run_guarded_startup_sequence(
            || Ok::<_, String>(TextEngine::new()),
            || {
                let mut attrs = WindowAttributes::default().with_title(title);
                if is_current_env_x11() {
                    let monitor_sf = event_loop
                        .primary_monitor()
                        .or_else(|| event_loop.available_monitors().next())
                        .map_or(1.0, |m| m.scale_factor());
                    let (phys_w, phys_h) =
                        validate_x11_physical_window_size(logical_w, logical_h, monitor_sf)?;
                    attrs = attrs
                        .with_inner_size(PhysicalSize::new(u32::from(phys_w), u32::from(phys_h)));
                } else {
                    attrs = attrs.with_inner_size(LogicalSize::new(logical_w, logical_h));
                }
                event_loop
                    .create_window(attrs)
                    .map(Arc::new)
                    .map_err(|err| err.to_string())
            },
            |window: &Arc<Window>| {
                GpuWindowRenderer::new_with_display_and_wakeup(
                    Arc::clone(window),
                    display_handle,
                    Arc::new(move || {
                        let _ = wake_proxy.send_event(AppEvent::DeviceHealthChanged);
                    }),
                )
            },
        );

        let (text_engine, window, renderer) = match startup {
            Ok(triple) => triple,
            Err(err) => {
                self.core.record_error(Error::Fatal(err));
                event_loop.exit();
                return;
            }
        };

        if std::env::var_os("WEFT_LOG_GPU_INFO").is_some() {
            let mut stdout = io::stdout().lock();
            let _ = write_line_safe(
                &mut stdout,
                &format!(
                    "weft gpu: os={} arch={} adapter={}",
                    std::env::consts::OS,
                    std::env::consts::ARCH,
                    renderer.adapter_summary()
                ),
            );
        }

        let initial_sf = window.scale_factor();
        self.core
            .coordinator_mut()
            .set_initial_scale_factor(initial_sf);
        let init_ime = self.ime.on_window_created();
        apply_ime_call(&window, init_ime);
        window.request_redraw();
        self.text_engine = Some(text_engine);
        self.window = Some(window);
        self.renderer = Some(renderer);
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        if self.core.is_exiting() {
            event_loop.exit();
            return;
        }
        match event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                if let Some(renderer) = self.renderer.as_mut() {
                    match renderer.resize(size.width, size.height) {
                        Ok(FrameStatus::NeedsRedraw) => {
                            if let Some(window) = self.window.as_ref() {
                                window.request_redraw();
                            }
                        }
                        Ok(
                            FrameStatus::Skipped | FrameStatus::Rendered | FrameStatus::Occluded,
                        ) => {}
                        Err(err) => {
                            self.core
                                .record_error(Error::Fatal(format!("resize error: {err}")));
                            event_loop.exit();
                        }
                    }
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if self
                    .core
                    .coordinator_mut()
                    .on_scale_factor_changed(scale_factor)
                {
                    self.sync_cursor();
                }
                if let Some(window) = self.window.as_ref() {
                    window.request_redraw();
                }
            }
            WindowEvent::Occluded(occluded) => {
                if self.core.coordinator_mut().on_occlusion_changed(occluded) {
                    if let Some(window) = self.window.as_ref() {
                        window.request_redraw();
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let Some(sf) = self.window.as_ref().map(|w| w.scale_factor()) {
                    if self
                        .core
                        .coordinator_mut()
                        .on_cursor_moved(position.x, position.y, sf)
                    {
                        self.sync_cursor();
                        if let Some(window) = self.window.as_ref() {
                            window.request_redraw();
                        }
                    }
                }
            }
            WindowEvent::CursorLeft { .. } | WindowEvent::Focused(false) => {
                self.clear_pointer_state();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if let Some(sf) = self.window.as_ref().map(|w| w.scale_factor()) {
                    if self
                        .core
                        .coordinator_mut()
                        .on_mouse_wheel(translate_wheel_delta(delta), sf)
                    {
                        self.sync_cursor();
                        if let Some(window) = self.window.as_ref() {
                            window.request_redraw();
                        }
                    }
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                let sf = self
                    .window
                    .as_ref()
                    .map_or(self.core.coordinator().window_scale_factor(), |w| {
                        w.scale_factor()
                    });
                match state {
                    ElementState::Pressed => {
                        let mut query = TextEngineQuery(&mut self.text_engine);
                        match self.core.on_mouse_pressed(sf, &mut query) {
                            StepOutcome::Continue => {
                                self.sync_ime_after_event();
                                self.sync_cursor();
                                if let Some(window) = self.window.as_ref() {
                                    window.request_redraw();
                                }
                            }
                            StepOutcome::Exit => {
                                event_loop.exit();
                            }
                        }
                    }
                    ElementState::Released => match self.core.on_mouse_released(sf) {
                        StepOutcome::Continue => {
                            self.sync_ime_after_event();
                            self.sync_cursor();
                            if let Some(window) = self.window.as_ref() {
                                window.request_redraw();
                            }
                        }
                        StepOutcome::Exit => {
                            event_loop.exit();
                        }
                    },
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => {
                if let Some(key_press) = translate_key_input(
                    event.state,
                    is_synthetic,
                    &event.logical_key,
                    event.text.as_deref(),
                    event.repeat,
                    self.modifiers,
                ) {
                    let outcome = self.core.on_key_pressed(&key_press);
                    match outcome.step {
                        StepOutcome::Exit => {
                            event_loop.exit();
                        }
                        StepOutcome::Continue => {
                            if should_close_on_key(
                                self.exit_on_escape,
                                key_press.key,
                                outcome.consumed,
                            ) {
                                event_loop.exit();
                            } else {
                                self.sync_ime_after_event();
                                self.sync_cursor();
                                if outcome.needs_redraw {
                                    if let Some(window) = self.window.as_ref() {
                                        window.request_redraw();
                                    }
                                }
                            }
                        }
                    }
                }
            }
            WindowEvent::Ime(ime) => {
                let engine_event = translate_ime_event(ime);
                let outcome = self.core.on_ime_event(&engine_event);
                match outcome.step {
                    StepOutcome::Exit => {
                        event_loop.exit();
                    }
                    StepOutcome::Continue => {
                        self.sync_ime_after_ime_event(&engine_event);
                        self.sync_cursor();
                        if outcome.needs_redraw {
                            if let Some(window) = self.window.as_ref() {
                                window.request_redraw();
                            }
                        }
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                self.render(event_loop);
            }
            _ => {}
        }
    }
}

/// Translate a winit `WindowEvent::MouseWheel` delta into an engine [`WheelDelta`] (RFC 0011).
pub(crate) fn translate_wheel_delta(delta: MouseScrollDelta) -> WheelDelta {
    match delta {
        MouseScrollDelta::LineDelta(x, y) => WheelDelta::Lines { x, y },
        MouseScrollDelta::PixelDelta(position) => WheelDelta::Pixels {
            x: position.x,
            y: position.y,
        },
    }
}

/// Translate a winit `WindowEvent::Ime` event into an engine [`ImeEvent`] (RFC 0011 IME).
pub(crate) fn translate_ime_event(ime: WinitIme) -> ImeEvent {
    match ime {
        WinitIme::Enabled => ImeEvent::Enabled,
        WinitIme::Preedit(text, cursor) => ImeEvent::Preedit {
            text,
            cursor: cursor.map(|(start, end)| start..end),
        },
        WinitIme::Commit(text) => ImeEvent::Commit(text),
        WinitIme::Disabled => ImeEvent::Disabled,
    }
}

/// Translate winit's tracked [`ModifiersState`] into engine [`EngineModifiers`].
pub(crate) fn translate_modifiers(state: ModifiersState) -> EngineModifiers {
    EngineModifiers {
        shift: state.shift_key(),
        ctrl: state.control_key(),
        alt: state.alt_key(),
        super_key: state.super_key(),
    }
}

/// Filter and translate a winit `KeyboardInput` event's fields into an engine [`KeyPress`].
///
/// Releases and synthetic presses (`is_synthetic`) are ignored (`None`).
pub(crate) fn translate_key_input(
    state: ElementState,
    is_synthetic: bool,
    logical_key: &WinitKey,
    text: Option<&str>,
    repeat: bool,
    modifiers: ModifiersState,
) -> Option<KeyPress> {
    if state != ElementState::Pressed || is_synthetic {
        return None;
    }
    let key = match logical_key {
        WinitKey::Named(NamedKey::Tab) => EngineKey::Tab,
        WinitKey::Named(NamedKey::Enter) => EngineKey::Enter,
        WinitKey::Named(NamedKey::Space) => EngineKey::Space,
        WinitKey::Named(NamedKey::Escape) => EngineKey::Escape,
        WinitKey::Named(NamedKey::ArrowLeft) => EngineKey::ArrowLeft,
        WinitKey::Named(NamedKey::ArrowRight) => EngineKey::ArrowRight,
        WinitKey::Named(NamedKey::Home) => EngineKey::Home,
        WinitKey::Named(NamedKey::End) => EngineKey::End,
        WinitKey::Named(NamedKey::Backspace) => EngineKey::Backspace,
        WinitKey::Named(NamedKey::Delete) => EngineKey::Delete,
        WinitKey::Named(NamedKey::Process) => EngineKey::Process,
        _ => EngineKey::Other,
    };
    Some(KeyPress {
        key,
        text: text.map(Box::<str>::from),
        modifiers: translate_modifiers(modifiers),
        repeat,
    })
}

/// Decide whether a key press closes the window: only an unconsumed Escape when `exit_on_escape`
/// is enabled (RFC 0011 Keys, Escape and closing).
pub(crate) fn should_close_on_key(exit_on_escape: bool, key: EngineKey, consumed: bool) -> bool {
    exit_on_escape && key == EngineKey::Escape && !consumed
}

/// Determine whether `winit` will select its X11 backend on the current environment, mirroring
/// `winit 0.30.13`'s `platform_impl/linux/mod.rs` selection order (Wayland takes precedence when
/// `WAYLAND_DISPLAY` or `WAYLAND_SOCKET` is non-empty; X11 is only selected on X11-capable Unix
/// targets when `DISPLAY` is non-empty).
fn will_use_x11_backend(
    is_unix_x11_target: bool,
    wayland_display: Option<&str>,
    wayland_socket: Option<&str>,
    x11_display: Option<&str>,
) -> bool {
    if !is_unix_x11_target {
        return false;
    }
    let has_wayland = wayland_display.is_some_and(|v| !v.is_empty())
        || wayland_socket.is_some_and(|v| !v.is_empty());
    let has_x11 = x11_display.is_some_and(|v| !v.is_empty());
    !has_wayland && has_x11
}

fn is_current_env_x11() -> bool {
    let is_unix_x11_target = cfg!(any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
    ));
    will_use_x11_backend(
        is_unix_x11_target,
        std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
        std::env::var("WAYLAND_SOCKET").ok().as_deref(),
        std::env::var("DISPLAY").ok().as_deref(),
    )
}

/// Validate that scaling a logical window size by `scale_factor` stays within X11's 16-bit
/// physical pixel protocol bounds (`1..=u16::MAX`), preventing `winit`'s X11 `create_window`
/// from panicking on `dimensions.try_into().unwrap()`.
fn validate_x11_physical_window_size(
    logical_width: f64,
    logical_height: f64,
    scale_factor: f64,
) -> Result<(u16, u16), String> {
    if !scale_factor.is_sign_positive() || !scale_factor.is_normal() {
        return Err(format!(
            "invalid X11 scale factor `{scale_factor}`: expected a positive normal float"
        ));
    }
    let phys_w = (logical_width * scale_factor).round();
    let phys_h = (logical_height * scale_factor).round();
    let max_u16 = f64::from(u16::MAX);
    if !phys_w.is_finite()
        || !phys_h.is_finite()
        || phys_w < 1.0
        || phys_h < 1.0
        || phys_w > max_u16
        || phys_h > max_u16
    {
        return Err(format!(
            "initial window size ({logical_width}x{logical_height}) at X11 scale factor `{scale_factor}` produces physical dimensions outside X11 16-bit bounds (1..={})",
            u16::MAX
        ));
    }
    Ok((phys_w as u16, phys_h as u16))
}

/// Validate an optional `WINIT_X11_SCALE_FACTOR` environment value using the exact rules
/// enforced by `winit`'s X11 RandR monitor initialization (`randr.rs`) plus X11's 16-bit
/// physical window bounds (`1..=u16::MAX`), converting invalid or out-of-range values into
/// a clean CLI error instead of letting `winit` panic during window startup.
fn validate_winit_x11_scale_factor(
    raw: Option<&str>,
    logical_width: f64,
    logical_height: f64,
) -> Result<(), String> {
    let Some(val) = raw else {
        return Ok(());
    };
    if val.is_empty() || val.to_lowercase() == "randr" {
        return Ok(());
    }
    if let Ok(dpi) = val.parse::<f64>() {
        if dpi.is_sign_positive() && dpi.is_normal() {
            validate_x11_physical_window_size(logical_width, logical_height, dpi)
                .map_err(|e| format!("invalid WINIT_X11_SCALE_FACTOR=`{val}`: {e}"))?;
            return Ok(());
        }
    }
    Err(format!(
        "invalid WINIT_X11_SCALE_FACTOR=`{val}`: expected a positive normal float or `randr`"
    ))
}

fn validate_startup_display_env(
    is_unix_x11_target: bool,
    wayland_display: Option<&str>,
    wayland_socket: Option<&str>,
    x11_display: Option<&str>,
    x11_scale_factor: Option<&str>,
    logical_width: f64,
    logical_height: f64,
) -> Result<(), String> {
    if !will_use_x11_backend(
        is_unix_x11_target,
        wayland_display,
        wayland_socket,
        x11_display,
    ) {
        return Ok(());
    }
    validate_winit_x11_scale_factor(x11_scale_factor, logical_width, logical_height)
}

/// Safely drop a partially constructed startup resource inside the suppressed panic boundary so
/// a secondary drop panic never replaces the primary startup error or prints default panic output.
fn drop_startup_resource_guarded<T>(resource: T) {
    let _ = run_with_suppressed_panic_hook("cleanup after startup failure", move || {
        drop(resource);
        Ok::<(), String>(())
    });
}

/// Production startup sequence pairing guarded font/text-engine initialization, guarded window
/// creation, and guarded GPU initialization. If any later stage fails or unwinds, all
/// already-constructed partial resources are dropped exactly once inside their own guarded
/// cleanup boundaries while preserving the primary startup error string.
#[doc(hidden)]
pub fn run_guarded_startup_sequence<T, W, G, FText, FWin, FGpu>(
    init_text: FText,
    create_window: FWin,
    init_gpu: FGpu,
) -> Result<(T, W, G), String>
where
    FText: FnOnce() -> Result<T, String>,
    FWin: FnOnce() -> Result<W, String>,
    FGpu: FnOnce(&W) -> Result<G, String>,
{
    let text_engine =
        run_with_suppressed_panic_hook("failed to initialize text engine", init_text)?;
    let window =
        match run_with_suppressed_panic_hook("failed to create native window", create_window) {
            Ok(w) => w,
            Err(err) => {
                drop_startup_resource_guarded(text_engine);
                return Err(err);
            }
        };
    let gpu = match run_with_suppressed_panic_hook("failed to initialize GPU renderer", || {
        init_gpu(&window)
    }) {
        Ok(g) => g,
        Err(err) => {
            drop_startup_resource_guarded(window);
            drop_startup_resource_guarded(text_engine);
            return Err(err);
        }
    };
    Ok((text_engine, window, gpu))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_app_window(
    mut program: Program,
    setup: HostSetup,
    watch_sources: bool,
    shared: Arc<SharedState>,
    end_guard: EndOnDrop,
    event_handlers: HashMap<String, EventHandler>,
    error_handler: Option<ErrorHandler>,
    frame_handler: Option<FrameHandler>,
    custom_title: Option<String>,
    inner_size: (f64, f64),
    exit_on_escape: bool,
) -> Result<(), Error> {
    let (width, height) = inner_size;

    // Step 1: validate window size.
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err(Error::Fatal(format!(
            "invalid window size: {width}x{height}"
        )));
    }

    // Step 2: validate display environment (X11).
    let is_unix_x11_target = cfg!(any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
    ));
    validate_startup_display_env(
        is_unix_x11_target,
        std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
        std::env::var("WAYLAND_SOCKET").ok().as_deref(),
        std::env::var("DISPLAY").ok().as_deref(),
        std::env::var("WINIT_X11_SCALE_FACTOR").ok().as_deref(),
        width,
        height,
    )
    .map_err(Error::Fatal)?;

    let watch: Option<ProjectWatch> = if watch_sources {
        program.take_watch()
    } else {
        None
    };

    // Steps 3-5: root instance, schema publish, first drain.
    let mut core = HostCore::start(
        program,
        setup,
        watch_sources,
        Arc::clone(&shared),
        end_guard,
        event_handlers,
        error_handler,
        #[cfg(test)]
        None,
    )?;
    if let Some(handler) = frame_handler {
        core.set_frame_handler(handler);
    }

    // Step 6: early return without creating an event loop.
    if core.should_exit() {
        return core.finish(Ok::<(), &str>(()));
    }

    // Step 7: event loop creation inside startup guard.
    let event_loop = run_with_suppressed_panic_hook("failed to create event loop", || {
        EventLoop::<AppEvent>::with_user_event().build()
    })
    .map_err(Error::Fatal)?;

    // Step 8: control flow and wake-up proxy.
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    let wake_proxy = proxy.clone();
    shared.install_waker(Arc::new(move || {
        let _ = wake_proxy.send_event(AppEvent::HostWake);
    }));

    // Step 9: dev watcher, starting from the inputs Program::load recorded.
    if let Some(watch) = watch {
        let source_proxy = proxy.clone();
        let watcher = watch
            .start(move || source_proxy.send_event(AppEvent::SourceChanged).is_ok())
            .map_err(|err| Error::Fatal(format!("failed to start file watcher: {err}")))?;
        core.set_watcher(watcher);
    }

    // Step 10 & 11: run the event loop and finish (ending the app).
    let mut app = WeftApp::new(core, proxy, custom_title, inner_size, exit_on_escape);
    let result = event_loop.run_app(&mut app);
    app.core.finish(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_winit_x11_scale_factor_only_on_x11_and_guards_platform_init_panics() {
        let (w, h) = DEFAULT_INNER_SIZE;
        // Non-Unix/non-X11 targets (Windows/macOS) ignore X11-only env vars completely.
        assert_eq!(
            validate_startup_display_env(false, None, None, Some(":0"), Some("abc"), w, h),
            Ok(())
        );
        // Native Wayland sessions (WAYLAND_DISPLAY or WAYLAND_SOCKET set) ignore X11-only env vars
        // even when XWayland also sets DISPLAY.
        assert_eq!(
            validate_startup_display_env(
                true,
                Some("wayland-0"),
                None,
                Some(":0"),
                Some("abc"),
                w,
                h
            ),
            Ok(())
        );
        assert_eq!(
            validate_startup_display_env(true, None, Some("3"), Some(":0"), Some("abc"), w, h),
            Ok(())
        );
        // No X11 DISPLAY set -> X11 backend won't initialize anyway (winit returns normal Err).
        assert_eq!(
            validate_startup_display_env(true, None, None, None, Some("abc"), w, h),
            Ok(())
        );

        // X11 backend active (Unix X11 target + DISPLAY + no Wayland) enforces exact randr.rs rules.
        for valid in [
            None,
            Some(""),
            Some("randr"),
            Some("RANDR"),
            Some("1"),
            Some("1.5"),
            Some("2.0"),
        ] {
            assert_eq!(
                validate_startup_display_env(true, None, None, Some(":0"), valid, w, h),
                Ok(()),
                "valid={valid:?}"
            );
        }
        for invalid in [
            "abc", " 1.5", "0", "-0.0", "-1.5", "NaN", "inf", "-inf", "1e-320", "200", "118",
            "1e-6",
        ] {
            let err =
                validate_startup_display_env(true, None, None, Some(":0"), Some(invalid), w, h)
                    .unwrap_err();
            assert!(err.contains("WINIT_X11_SCALE_FACTOR"), "{err}");
            assert!(err.contains(invalid), "{err}");
        }

        // Physical X11 window dimension bounds (1..=u16::MAX) reject overflows & underflows.
        assert_eq!(
            validate_x11_physical_window_size(560.0, 380.0, 2.0),
            Ok((1120, 760))
        );
        assert!(validate_x11_physical_window_size(560.0, 380.0, 120.0).is_err());
        assert!(validate_x11_physical_window_size(560.0, 380.0, 0.0001).is_err());

        // Guarded platform startup turns X11 `.expect()`/`.unwrap()` panics into clean Err.
        let err =
            run_with_suppressed_panic_hook::<(), &str, _>("failed to create event loop", || {
                panic!("X server missing XInput extension");
            })
            .unwrap_err();
        assert!(err.contains("X server missing XInput extension"), "{err}");

        let err2 =
            run_with_suppressed_panic_hook::<(), &str, _>("failed to create native window", || {
                panic!("called `Result::unwrap()` on an `Err` value: TryFromIntError(())");
            })
            .unwrap_err();
        assert!(err2.contains("failed to create native window"), "{err2}");
    }

    #[test]
    fn gpu_surface_host_returns_empty_queries_before_text_engine_exists() {
        let mut renderer = None;
        let mut text_engine = None;
        let mut host = GpuSurfaceHost {
            renderer: &mut renderer,
            text_engine: &mut text_engine,
            recorder: None,
        };
        assert_eq!(host.line_width("abc", 16.0, FontWeight::Regular), 0.0);
        assert_eq!(host.line_caret_x("abc", 16.0, FontWeight::Regular, 2), 0.0);
        assert_eq!(
            host.line_boundary_at("abc", 16.0, FontWeight::Regular, 10.0),
            None
        );
        assert!(host
            .line_spans("abc", 16.0, FontWeight::Regular, 0..2)
            .is_empty());
    }
}
