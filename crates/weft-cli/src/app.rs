#[cfg(test)]
mod reload_tests;
pub(super) mod snapshot;

use std::io::{self, Write};
use std::sync::Arc;

use crate::dev::{into_reload_update, ProjectWatch, Watcher};
use weft_compiler::program::ComponentId;
use weft_compiler::ExecutableProgram;
use weft_engine::{
    drive_window_redraw, FrameCoordinator, LiveComponent, RedrawHost, ReloadUpdate,
    RenderStepOutcome, Revision,
};
use weft_layout::Size;
use weft_render::{
    run_with_suppressed_panic_hook, Color, DisplayList, FontWeight, FrameStatus, GpuWindowRenderer,
    TextEngine,
};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::window::{CursorIcon, Window, WindowAttributes, WindowId};

#[derive(Debug, Clone, Copy)]
enum AppEvent {
    DeviceHealthChanged,
    SourceChanged,
}

/// Initial logical window size requested on startup.
const INITIAL_WINDOW_LOGICAL_WIDTH: f64 = 560.0;
const INITIAL_WINDOW_LOGICAL_HEIGHT: f64 = 380.0;

struct GpuRedrawHost<'a> {
    watcher: Option<&'a Watcher>,
    renderer: &'a mut Option<GpuWindowRenderer>,
    text_engine: &'a mut Option<TextEngine>,
    background: Color,
}

impl RedrawHost for GpuRedrawHost<'_> {
    fn take_reload(&mut self, diagnostics: &mut impl Write) -> Option<ReloadUpdate> {
        self.watcher
            .and_then(Watcher::take)
            .map(|result| into_reload_update(result, diagnostics))
    }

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
        scale_factor: f64,
    ) -> Result<FrameStatus, String> {
        match (self.renderer.as_mut(), self.text_engine.as_mut()) {
            (Some(r), Some(te)) => r.render_frame(display_list, te, self.background, scale_factor),
            (None, _) => Err("GPU renderer not initialized".to_string()),
            (_, None) => Err("text engine not initialized".to_string()),
        }
    }
}

struct WeftApp {
    coordinator: FrameCoordinator,
    watcher: Option<Watcher>,
    proxy: EventLoopProxy<AppEvent>,
    window: Option<Arc<Window>>,
    renderer: Option<GpuWindowRenderer>,
    text_engine: Option<TextEngine>,
}

impl WeftApp {
    fn new(
        coordinator: FrameCoordinator,
        proxy: EventLoopProxy<AppEvent>,
        watch: Option<ProjectWatch>,
    ) -> Result<Self, String> {
        let source_proxy = proxy.clone();
        let watcher = watch
            .map(|watch| {
                watch.start(move || source_proxy.send_event(AppEvent::SourceChanged).is_ok())
            })
            .transpose()
            .map_err(|err| format!("failed to start file watcher: {err}"))?;
        Ok(Self {
            coordinator,
            watcher,
            proxy,
            window: None,
            renderer: None,
            text_engine: None,
        })
    }

    fn receive_reload(&mut self) -> bool {
        if let Some(result) = self.watcher.as_ref().and_then(Watcher::take) {
            let update = into_reload_update(result, &mut io::stderr().lock());
            self.coordinator.accept_reload(update);
            return true;
        }
        false
    }

    fn sync_cursor(&self) {
        if let Some(window) = self.window.as_ref() {
            window.set_cursor(if self.coordinator.is_hovering_button() {
                CursorIcon::Pointer
            } else {
                CursorIcon::Default
            });
        }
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
                    self.coordinator.record_error(err);
                    event_loop.exit();
                    return true;
                }
            }
        }
        false
    }

    fn render(&mut self, event_loop: &ActiveEventLoop) {
        self.receive_reload();
        let Some(window) = self.window.as_ref().map(Arc::clone) else {
            let _ = self.handle_device_health(event_loop);
            return;
        };
        let scale_factor = window.scale_factor();
        let phys = window.inner_size();
        let bg = Color::from_rgb8(24, 24, 24);

        let mut host = GpuRedrawHost {
            watcher: self.watcher.as_ref(),
            renderer: &mut self.renderer,
            text_engine: &mut self.text_engine,
            background: bg,
        };
        let prior_name = self
            .coordinator
            .has_pending_reload()
            .then(|| self.coordinator.component_name().to_owned());
        let mut stderr = io::stderr().lock();
        let (outcome, sync_cursor) = drive_window_redraw(
            &mut self.coordinator,
            scale_factor,
            phys.width,
            phys.height,
            &mut host,
            &mut stderr,
        );
        drop(stderr);
        if prior_name
            .as_deref()
            .is_some_and(|name| name != self.coordinator.component_name())
        {
            window.set_title(&format!("Weft — {}", self.coordinator.component_name()));
        }

        match outcome {
            RenderStepOutcome::Continue { needs_redraw } => {
                if sync_cursor {
                    self.sync_cursor();
                }
                if needs_redraw {
                    window.request_redraw();
                }
            }
            RenderStepOutcome::ExitWithError => {
                event_loop.exit();
            }
        }
    }

    fn clear_pointer_state(&mut self) {
        let changed = self.coordinator.clear_pointer();
        if let Some(window) = self.window.as_ref() {
            window.set_cursor(CursorIcon::Default);
            if changed {
                window.request_redraw();
            }
        }
    }
}

impl ApplicationHandler<AppEvent> for WeftApp {
    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::SourceChanged => {
                if self.receive_reload() {
                    if let Some(window) = &self.window {
                        window.request_redraw();
                    }
                }
            }
            AppEvent::DeviceHealthChanged => {
                let _ = self.handle_device_health(event_loop);
            }
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let title = format!("Weft — {}", self.coordinator.component_name());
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
                    let (phys_w, phys_h) = validate_x11_physical_window_size(
                        INITIAL_WINDOW_LOGICAL_WIDTH,
                        INITIAL_WINDOW_LOGICAL_HEIGHT,
                        monitor_sf,
                    )?;
                    attrs = attrs
                        .with_inner_size(PhysicalSize::new(u32::from(phys_w), u32::from(phys_h)));
                } else {
                    attrs = attrs.with_inner_size(LogicalSize::new(
                        INITIAL_WINDOW_LOGICAL_WIDTH,
                        INITIAL_WINDOW_LOGICAL_HEIGHT,
                    ));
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
                self.coordinator.record_error(err);
                event_loop.exit();
                return;
            }
        };

        if std::env::var_os("WEFT_LOG_GPU_INFO").is_some() {
            let mut stdout = io::stdout().lock();
            let _ = crate::write_line_safe(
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
        self.coordinator.set_initial_scale_factor(initial_sf);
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
                            self.coordinator
                                .record_error(format!("resize error: {err}"));
                            event_loop.exit();
                        }
                    }
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if self.coordinator.on_scale_factor_changed(scale_factor) {
                    self.sync_cursor();
                }
                if let Some(window) = self.window.as_ref() {
                    window.request_redraw();
                }
            }
            WindowEvent::Occluded(occluded) => {
                if self.coordinator.on_occlusion_changed(occluded) {
                    if let Some(window) = self.window.as_ref() {
                        window.request_redraw();
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let Some(sf) = self.window.as_ref().map(|w| w.scale_factor()) {
                    if self.coordinator.on_cursor_moved(position.x, position.y, sf) {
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
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                let sf = self
                    .window
                    .as_ref()
                    .map_or(self.coordinator.window_scale_factor(), |w| w.scale_factor());
                match state {
                    ElementState::Pressed => {
                        self.coordinator.on_mouse_pressed_at_scale(sf);
                        self.sync_cursor();
                        if let Some(window) = self.window.as_ref() {
                            window.request_redraw();
                        }
                    }
                    ElementState::Released => {
                        let mut stderr = io::stderr().lock();
                        let _ = self.coordinator.on_mouse_released_at_scale(sf, &mut stderr);
                        drop(stderr);
                        self.sync_cursor();
                        if let Some(window) = self.window.as_ref() {
                            window.request_redraw();
                        }
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed
                    && event.logical_key == Key::Named(NamedKey::Escape)
                {
                    event_loop.exit();
                }
            }
            WindowEvent::RedrawRequested => {
                self.render(event_loop);
            }
            _ => {}
        }
    }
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
fn validate_winit_x11_scale_factor(raw: Option<&str>) -> Result<(), String> {
    let Some(val) = raw else {
        return Ok(());
    };
    if val.is_empty() || val.to_lowercase() == "randr" {
        return Ok(());
    }
    if let Ok(dpi) = val.parse::<f64>() {
        if dpi.is_sign_positive() && dpi.is_normal() {
            validate_x11_physical_window_size(
                INITIAL_WINDOW_LOGICAL_WIDTH,
                INITIAL_WINDOW_LOGICAL_HEIGHT,
                dpi,
            )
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
) -> Result<(), String> {
    if !will_use_x11_backend(
        is_unix_x11_target,
        wayland_display,
        wayland_socket,
        x11_display,
    ) {
        return Ok(());
    }
    validate_winit_x11_scale_factor(x11_scale_factor)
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
pub(crate) fn run_guarded_startup_sequence<T, W, G, FText, FWin, FGpu>(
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

pub fn run_component(
    program: Arc<ExecutableProgram>,
    component_id: ComponentId,
) -> Result<(), String> {
    run_window(
        || LiveComponent::new(program, component_id).map(FrameCoordinator::new),
        None,
    )
}

pub(crate) fn run_dev(revision: Revision, watch: ProjectWatch) -> Result<(), String> {
    run_window(|| FrameCoordinator::from_revision(revision), Some(watch))
}

fn run_window(
    initialize: impl FnOnce() -> Result<FrameCoordinator, String>,
    watch: Option<ProjectWatch>,
) -> Result<(), String> {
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
    )?;
    let coordinator = initialize()?;
    let event_loop = run_with_suppressed_panic_hook("failed to create event loop", || {
        EventLoop::<AppEvent>::with_user_event().build()
    })?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    let mut app = WeftApp::new(coordinator, proxy, watch)?;
    let result = event_loop.run_app(&mut app);
    app.coordinator.finish(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_winit_x11_scale_factor_only_on_x11_and_guards_platform_init_panics() {
        // Non-Unix/non-X11 targets (Windows/macOS) ignore X11-only env vars completely.
        assert_eq!(
            validate_startup_display_env(false, None, None, Some(":0"), Some("abc")),
            Ok(())
        );
        // Native Wayland sessions (WAYLAND_DISPLAY or WAYLAND_SOCKET set) ignore X11-only env vars
        // even when XWayland also sets DISPLAY.
        assert_eq!(
            validate_startup_display_env(true, Some("wayland-0"), None, Some(":0"), Some("abc")),
            Ok(())
        );
        assert_eq!(
            validate_startup_display_env(true, None, Some("3"), Some(":0"), Some("abc")),
            Ok(())
        );
        // No X11 DISPLAY set -> X11 backend won't initialize anyway (winit returns normal Err).
        assert_eq!(
            validate_startup_display_env(true, None, None, None, Some("abc")),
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
                validate_startup_display_env(true, None, None, Some(":0"), valid),
                Ok(()),
                "valid={valid:?}"
            );
        }
        for invalid in [
            "abc", " 1.5", "0", "-0.0", "-1.5", "NaN", "inf", "-inf", "1e-320", "200", "118",
            "1e-6",
        ] {
            let err = validate_startup_display_env(true, None, None, Some(":0"), Some(invalid))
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
}
