use std::cell::Cell;
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, Once};
use weft_layout::Rect;

#[cfg(feature = "gpu")]
use std::num::NonZeroUsize;
#[cfg(feature = "gpu")]
use std::ops::Range;

mod effects;
#[cfg(feature = "gpu")]
mod text_cache;

pub use effects::{BoxFill, Gradient, GradientKind};

#[cfg(feature = "gpu")]
use parley::{
    Affinity, Cursor, FontContext, FontFamily, FontWeight as ParleyWeight, GenericFamily, Layout,
    LayoutContext, PositionedLayoutItem, StyleProperty,
};
#[cfg(feature = "gpu")]
use vello::kurbo::{Affine, Diagonal2, RoundedRect, Shape, Stroke};
#[cfg(feature = "gpu")]
use vello::peniko::{BlendMode, Color as PenikoColor, Fill};
#[cfg(feature = "gpu")]
use vello::wgpu;
#[cfg(feature = "gpu")]
use vello::{
    AaConfig, AaSupport, FontEmbolden, Glyph, RenderParams, Renderer, RendererOptions, Scene,
};
#[cfg(feature = "gpu")]
use weft_layout::Size;
#[cfg(feature = "gpu")]
use winit::event_loop::OwnedDisplayHandle;
#[cfg(feature = "gpu")]
use winit::window::Window;

/// sRGBA color (0.0..=1.0).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const WHITE: Self = Self::rgb(1.0, 1.0, 1.0);
    pub const BLACK: Self = Self::rgb(0.0, 0.0, 0.0);

    pub const fn rgb(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub const fn from_rgb8(r: u8, g: u8, b: u8) -> Self {
        Self::from_rgba8([r, g, b, 255])
    }

    pub const fn from_rgba8([r, g, b, a]: [u8; 4]) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: a as f32 / 255.0,
        }
    }

    #[cfg(feature = "gpu")]
    pub fn to_peniko(self) -> PenikoColor {
        PenikoColor::new([self.r, self.g, self.b, self.a])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FontWeight {
    #[default]
    Regular,
    Medium,
    Bold,
}

#[cfg(feature = "gpu")]
impl FontWeight {
    fn to_parley(self) -> ParleyWeight {
        match self {
            FontWeight::Regular => ParleyWeight::NORMAL,
            FontWeight::Medium => ParleyWeight::MEDIUM,
            FontWeight::Bold => ParleyWeight::BOLD,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
}

/// Backend-agnostic 2D vector drawing commands submitted to GPU backends (`wgpu` + `vello`).
#[derive(Debug, Clone, PartialEq)]
pub enum PaintCommand {
    FillRoundedRect {
        rect: Rect,
        radius: f32,
        color: Color,
    },
    StrokeRoundedRect {
        rect: Rect,
        radius: f32,
        stroke_width: f32,
        color: Color,
    },
    /// A rounded outer contour with an inset cutout. Preserves small corner
    /// radii when a centered stroke's round joins would exceed the requested radius.
    FillRoundedBorder {
        rect: Rect,
        radius: f32,
        width: f32,
        color: Color,
    },
    /// Shape and paint the label inside its content rectangle. Overflow is clipped at the
    /// rectangle; on an axis where the text fits, the clip is one logical pixel larger on each side.
    DrawText {
        rect: Rect,
        /// Unrounded content width used to break and align lines identically to measurement.
        wrap_width: f32,
        text: Arc<str>,
        font_size: f32,
        weight: FontWeight,
        color: Color,
        align: TextAlign,
    },
    /// Shape `text` as one line, with no width limit and start alignment:
    /// - its left edge is at `rect.x - offset_x`;
    /// - its line is centered vertically in `rect`, and that offset is not clamped at 0;
    /// - the drawing is clipped to `rect`.
    DrawTextLine {
        rect: Rect,
        offset_x: f32,
        text: Arc<str>,
        font_size: f32,
        weight: FontWeight,
        color: Color,
    },
    /// Fill a rounded rectangle with a gradient; see [`Gradient`] for what paints nothing.
    FillGradient {
        rect: Rect,
        radius: f32,
        gradient: Gradient,
    },
    /// The shadow of a box, as CSS `box-shadow` without spread: the shape of the box, moved by the
    /// offset and blurred by a Gaussian with a standard deviation of `blur / 2`, reaching
    /// `1.5 * blur` beyond the moved shape. All values are logical pixels.
    ///
    /// `rect` and `radius` are those of the border box that casts the shadow, not of the shadow.
    /// A radius above half the shorter side counts as that half. A blur of 0 or less has a sharp,
    /// antialiased edge. Nothing is painted for a box without a positive width and height or for a
    /// color with alpha 0.
    DrawShadow {
        rect: Rect,
        radius: f32,
        offset_x: f32,
        offset_y: f32,
        blur: f32,
        color: Color,
        /// Also paint the shadow beneath the box. Otherwise the box is cut out of it.
        under_box: bool,
    },
    /// Start a group that is drawn as one picture and then blended once with `opacity`. It does
    /// not clip.
    ///
    /// Every `PushOpacity` must be balanced by a [`PaintCommand::PopOpacity`], properly nested
    /// with the clips. An opacity of 1 or more, or NaN, draws the group as it is; at 0 or less
    /// nothing in it is drawn.
    PushOpacity { opacity: f32 },
    /// End the most recently started opacity group.
    PopOpacity,
    /// Push a rounded-rectangle clip layer in logical coordinates.
    /// Every `PushClip` must be balanced by a matching [`PaintCommand::PopClip`].
    PushClip { rect: Rect, radius: f32 },
    /// Pop the most recently pushed clip layer.
    PopClip,
}

#[cfg(feature = "gpu")]
fn kurbo_rect(rect: Rect) -> vello::kurbo::Rect {
    vello::kurbo::Rect::new(
        f64::from(rect.x),
        f64::from(rect.y),
        f64::from(rect.x) + f64::from(rect.width),
        f64::from(rect.y) + f64::from(rect.height),
    )
}

#[cfg(feature = "gpu")]
fn rounded_shape(rect: Rect, radius: f32) -> RoundedRect {
    kurbo_rect(rect).to_rounded_rect(f64::from(radius))
}

/// Recorded frame scene ready to be executed by a GPU backend.
#[derive(Debug, Clone, Default)]
pub struct DisplayList {
    commands: Vec<PaintCommand>,
}

impl DisplayList {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, cmd: PaintCommand) {
        self.commands.push(cmd);
    }

    /// Paint the fill first, then the border entirely inside the outer rounded rectangle.
    ///
    /// `radius` is limited to half the shorter side. A color fill becomes a
    /// [`PaintCommand::FillRoundedRect`] and a gradient a [`PaintCommand::FillGradient`].
    pub fn paint_box(
        &mut self,
        rect: Rect,
        radius: f32,
        fill: Option<BoxFill>,
        border: Option<(f32, Color)>,
    ) {
        let half = rect.width.min(rect.height) * 0.5;
        let radius = radius.min(half);
        match fill {
            Some(BoxFill::Color(color)) => self.push(PaintCommand::FillRoundedRect {
                rect,
                radius,
                color,
            }),
            Some(BoxFill::Gradient(gradient)) => self.push(PaintCommand::FillGradient {
                rect,
                radius,
                gradient,
            }),
            None => {}
        }
        if let Some((width, color)) = border.filter(|(w, _)| *w > 0.0 && half > 0.0) {
            if width >= half {
                self.push(PaintCommand::FillRoundedRect {
                    rect,
                    radius,
                    color,
                });
            } else if radius < width * 0.5 {
                self.push(PaintCommand::FillRoundedBorder {
                    rect,
                    radius,
                    width,
                    color,
                });
            } else {
                let inset = width * 0.5;
                self.push(PaintCommand::StrokeRoundedRect {
                    rect: rect.inset(inset, inset),
                    radius: radius - inset,
                    stroke_width: width,
                    color,
                });
            }
        }
    }

    pub fn commands(&self) -> &[PaintCommand] {
        &self.commands
    }

    /// The number of commands.
    pub fn len(&self) -> usize {
        self.commands.len()
    }

    /// Whether there is no command.
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// Keep the first `len` commands and drop the rest; a `len` at or beyond [`DisplayList::len`]
    /// changes nothing. The caller keeps the clips and opacity groups balanced, for example by
    /// truncating to a length taken before an element was painted.
    pub fn truncate(&mut self, len: usize) {
        self.commands.truncate(len);
    }

    pub fn clear(&mut self) {
        self.commands.clear();
    }
}

/// Outcome of attempting to render and present a single GPU frame.
///
/// Note on [`FrameStatus::Rendered`]: native `wgpu::Queue::present` does not surface
/// present-time swapchain `Outdated`/`Lost` outcomes while the device remains healthy, so
/// `Rendered` guarantees that the frame was encoded, blitted, and submitted to the swapchain
/// queue with no recorded device error or loss up to submission return.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameStatus {
    Rendered,
    NeedsRedraw,
    Skipped,
    Occluded,
}

/// Validation result for surface dimensions against a GPU device's `max_texture_dimension_2d`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceDimensionCheck {
    ZeroSized,
    Valid {
        width: u32,
        height: u32,
    },
    ExceedsDeviceLimit {
        width: u32,
        height: u32,
        max_dim: u32,
    },
}

/// Validate candidate surface dimensions against `max_texture_dimension_2d`.
pub fn validate_surface_dimensions(width: u32, height: u32, max_dim: u32) -> SurfaceDimensionCheck {
    if width == 0 || height == 0 {
        SurfaceDimensionCheck::ZeroSized
    } else if width > max_dim || height > max_dim {
        SurfaceDimensionCheck::ExceedsDeviceLimit {
            width,
            height,
            max_dim,
        }
    } else {
        SurfaceDimensionCheck::Valid { width, height }
    }
}

/// Compute synthetic bold outline expansion strength (in glyph-space pixels) for a shaped run.
/// Returns `0.0` when synthetic emboldening is not requested or when a variable `wght` axis
/// already provides the requested weight, avoiding double-emboldening.
pub fn synthetic_embolden_strength(
    embolden_requested: bool,
    has_wght_variation: bool,
    font_size: f32,
) -> f64 {
    if embolden_requested && !has_wght_variation && font_size.is_finite() && font_size > 0.0 {
        f64::from(font_size) / 36.0
    } else {
        0.0
    }
}

/// Generation-scoped GPU device health tracker so late notifications from discarded devices
/// cannot poison or disrupt a newly recovered device.
#[derive(Debug, Default)]
pub struct DeviceHealth {
    current_generation: u64,
    uncaptured_error: Option<String>,
    device_lost: Option<String>,
}

impl DeviceHealth {
    pub fn new(generation: u64) -> Self {
        Self {
            current_generation: generation,
            uncaptured_error: None,
            device_lost: None,
        }
    }

    pub fn advance_generation(&mut self) -> u64 {
        self.current_generation = self.current_generation.wrapping_add(1);
        self.uncaptured_error = None;
        self.device_lost = None;
        self.current_generation
    }

    pub fn record_uncaptured_error(&mut self, generation: u64, err: String) -> bool {
        if generation != self.current_generation {
            return false;
        }
        if self.uncaptured_error.is_none() {
            self.uncaptured_error = Some(err);
        }
        true
    }

    pub fn record_device_lost(&mut self, generation: u64, msg: String) -> bool {
        if generation != self.current_generation {
            return false;
        }
        if self.device_lost.is_none() {
            self.device_lost = Some(msg);
        }
        true
    }

    pub fn snapshot(&self) -> (Option<String>, Option<String>) {
        (self.device_lost.clone(), self.uncaptured_error.clone())
    }

    fn check_uncaptured_error(&self) -> Result<(), String> {
        match &self.uncaptured_error {
            Some(err) => Err(format!("GPU uncaptured error: {err}")),
            None => Ok(()),
        }
    }

    /// Enforce device-lifetime health semantics when acquiring or recreating a surface:
    /// - Any already-recorded fatal `uncaptured_error` is surfaced immediately and never cleared.
    /// - Reusing the same active device preserves its generation and health (`Ok(None)`).
    /// - Switching to a genuinely new device advances the generation (`Ok(Some(new_gen))`).
    pub fn transition_on_device_selection(
        &mut self,
        same_device: bool,
    ) -> Result<Option<u64>, String> {
        self.check_uncaptured_error()?;
        if same_device {
            Ok(None)
        } else {
            Ok(Some(self.advance_generation()))
        }
    }
}

/// Pure, backend-agnostic recovery action returned by [`plan_surface_recovery`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SurfaceRecoveryPlan {
    SkipFrame,
    Proceed,
    RecreateSurface,
    RecreateDeviceAndSurface,
    Fatal(String),
}

/// Decide how to proceed before/after a frame given current dimensions, device health,
/// and surface state. Shared by `GpuWindowRenderer` and unit-tested headlessly.
pub fn plan_surface_recovery(
    width: u32,
    height: u32,
    max_dim: u32,
    has_surface: bool,
    device_lost: Option<&str>,
    uncaptured_error: Option<&str>,
) -> SurfaceRecoveryPlan {
    if let Some(err) = uncaptured_error {
        return SurfaceRecoveryPlan::Fatal(format!("GPU uncaptured error: {err}"));
    }
    if device_lost.is_some() {
        return SurfaceRecoveryPlan::RecreateDeviceAndSurface;
    }
    match validate_surface_dimensions(width, height, max_dim) {
        SurfaceDimensionCheck::ZeroSized => SurfaceRecoveryPlan::SkipFrame,
        SurfaceDimensionCheck::ExceedsDeviceLimit {
            width,
            height,
            max_dim,
        } => SurfaceRecoveryPlan::Fatal(format!(
            "surface dimensions {width}x{height} exceed GPU max_texture_dimension_2d ({max_dim})"
        )),
        SurfaceDimensionCheck::Valid { .. } => {
            if has_surface {
                SurfaceRecoveryPlan::Proceed
            } else {
                SurfaceRecoveryPlan::RecreateSurface
            }
        }
    }
}

/// Decide post-present status from device health observed after submitting/presenting a frame.
/// Any uncaptured error fails permanently; any device loss withholds `Rendered` so candidate
/// hit targets are not committed and the next redraw recovers the device.
pub fn classify_post_present_health(
    device_lost: Option<&str>,
    uncaptured_error: Option<&str>,
) -> Result<FrameStatus, String> {
    if let Some(err) = uncaptured_error {
        return Err(format!("GPU uncaptured error during frame: {err}"));
    }
    if device_lost.is_some() {
        return Ok(FrameStatus::NeedsRedraw);
    }
    Ok(FrameStatus::Rendered)
}

/// Verify device health after device/renderer/surface initialization completes.
/// Both uncaptured errors and immediate device loss fail initialization cleanly.
pub fn check_init_device_health(
    device_lost: Option<&str>,
    uncaptured_error: Option<&str>,
) -> Result<(), String> {
    if let Some(err) = uncaptured_error {
        return Err(format!("GPU uncaptured error during initialization: {err}"));
    }
    if let Some(reason) = device_lost {
        return Err(format!("GPU device lost during initialization: {reason}"));
    }
    Ok(())
}

/// Classify a fallback surface-acquire error (such as `CurrentSurfaceTexture::Validation`)
/// against live device health: any fatal uncaptured error stays fatal, a pure device loss
/// triggers device+surface recovery, and a healthy device treats the acquire failure as fatal.
pub fn classify_surface_acquire_fallback(
    status_desc: &str,
    device_lost: Option<&str>,
    uncaptured_error: Option<&str>,
) -> SurfaceRecoveryPlan {
    if let Some(err) = uncaptured_error {
        return SurfaceRecoveryPlan::Fatal(format!(
            "GPU uncaptured error during surface acquire ({status_desc}): {err}"
        ));
    }
    if device_lost.is_some() {
        return SurfaceRecoveryPlan::RecreateDeviceAndSurface;
    }
    SurfaceRecoveryPlan::Fatal(format!("surface acquire failed: {status_desc}"))
}

/// Verify device health immediately after swapchain reconfiguration (before calling
/// `get_current_texture`), preventing a device loss during `configure()` from triggering a
/// secondary `NotConfigured` validation error on immediate acquire.
pub fn check_post_reconfigure_health(
    device_lost: Option<&str>,
    uncaptured_error: Option<&str>,
) -> Result<Option<FrameStatus>, String> {
    if let Some(err) = uncaptured_error {
        return Err(format!(
            "GPU uncaptured error during surface reconfigure: {err}"
        ));
    }
    if device_lost.is_some() {
        return Ok(Some(FrameStatus::NeedsRedraw));
    }
    Ok(None)
}

/// Ordered sequence helper: reconfigure swapchain if needed, re-check device health BEFORE
/// calling `acquire`, and only invoke `acquire` if the device remained healthy.
/// Tested directly with a mock backend to enforce the call ordering invariant.
pub fn reconfigure_then_acquire<S, T, FReconf, FHealth, FAcquire>(
    surface: &mut S,
    needs_reconfigure: bool,
    reconfigure: FReconf,
    read_health: FHealth,
    acquire: FAcquire,
) -> Result<Result<T, FrameStatus>, String>
where
    FReconf: FnOnce(&mut S),
    FHealth: FnOnce() -> Result<(Option<String>, Option<String>), String>,
    FAcquire: FnOnce(&S) -> T,
{
    if needs_reconfigure {
        reconfigure(surface);
        let (lost, uncaptured) = read_health()?;
        if let Some(status) = check_post_reconfigure_health(lost.as_deref(), uncaptured.as_deref())?
        {
            return Ok(Err(status));
        }
    }
    Ok(Ok(acquire(surface)))
}

/// Action plan for reconfiguring an `Outdated` surface after re-querying surface capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutdatedReconfigurePlan<F> {
    pub target_format: F,
    pub rebuild_targets: bool,
    pub rebuild_blitter: bool,
}

/// Re-query supported surface formats during `Outdated` recovery and decide whether target
/// textures and/or the `TextureBlitter` must be rebuilt. Keeps `current_format` when it is
/// still supported; switches to the first available preferred format and requests a blitter
/// rebuild when the display environment drops the old format (even if dimensions are unchanged).
pub fn plan_outdated_surface_reconfigure<F: Copy + PartialEq>(
    current_width: u32,
    current_height: u32,
    new_width: u32,
    new_height: u32,
    current_format: F,
    available_formats: &[F],
    preferred_formats: &[F],
) -> Result<OutdatedReconfigurePlan<F>, String> {
    let target_format = if available_formats.contains(&current_format)
        && preferred_formats.contains(&current_format)
    {
        current_format
    } else {
        available_formats
            .iter()
            .copied()
            .find(|fmt| preferred_formats.contains(fmt))
            .ok_or_else(|| {
                "GPU window surface does not support Rgba8Unorm or Bgra8Unorm".to_string()
            })?
    };

    Ok(OutdatedReconfigurePlan {
        target_format,
        rebuild_targets: current_width != new_width || current_height != new_height,
        rebuild_blitter: target_format != current_format,
    })
}

/// Compute whether a window occlusion state transition should request a redraw.
pub fn should_redraw_after_occlusion(was_occluded: bool, now_occluded: bool) -> bool {
    was_occluded && !now_occluded
}

/// Ordered steps for creating a validated surface: select device & read limits BEFORE allocating
/// target textures or configuring the swapchain. Tested directly with a recording mock backend.
pub fn create_surface_prevalidated<D, S, FSelect, FAlloc>(
    width: u32,
    height: u32,
    select_device_and_limits: FSelect,
    allocate_and_configure: FAlloc,
) -> Result<Option<(D, u32, S)>, String>
where
    FSelect: FnOnce() -> Result<(D, u32), String>,
    FAlloc: FnOnce(&D, u32, u32) -> Result<S, String>,
{
    let (dev, max_dim) = select_device_and_limits()?;
    match validate_surface_dimensions(width, height, max_dim) {
        SurfaceDimensionCheck::ZeroSized => Ok(None),
        SurfaceDimensionCheck::ExceedsDeviceLimit {
            width,
            height,
            max_dim,
        } => Err(format!(
            "surface dimensions {width}x{height} exceed GPU max_texture_dimension_2d ({max_dim})"
        )),
        SurfaceDimensionCheck::Valid { width, height } => {
            let surface = allocate_and_configure(&dev, width, height)?;
            Ok(Some((dev, max_dim, surface)))
        }
    }
}

/// Select the first compatible adapter matching an optional `WGPU_ADAPTER_NAME` filter
/// (case-insensitive substring) in a single pass, returning the chosen item directly so
/// callers never re-enumerate adapters or invoke `wgpu`'s panicking `expect` helper.
pub fn select_adapter_by_name<T>(
    desired_adapter_name: Option<&str>,
    compatible_adapters: impl IntoIterator<Item = (String, T)>,
) -> Result<Option<T>, String> {
    let Some(desired) = desired_adapter_name else {
        return Ok(None);
    };
    let desired_lower = desired.to_lowercase();
    for (name, adapter) in compatible_adapters {
        if name.to_lowercase().contains(&desired_lower) {
            return Ok(Some(adapter));
        }
    }
    Err(format!(
        "WGPU_ADAPTER_NAME=`{desired}` did not match any compatible GPU adapter"
    ))
}

/// Read a generation-scoped [`DeviceHealth`] snapshot, turning a poisoned mutex into `Err`
/// rather than silently reporting a healthy device.
pub fn read_device_health_snapshot(
    health: &Mutex<DeviceHealth>,
) -> Result<(Option<String>, Option<String>), String> {
    Ok(lock_device_health(health)?.snapshot())
}

fn lock_device_health(
    health: &Mutex<DeviceHealth>,
) -> Result<std::sync::MutexGuard<'_, DeviceHealth>, String> {
    health
        .lock()
        .map_err(|_| "GPU device health lock poisoned".to_string())
}

fn lost_during_capability_query(
    (lost, uncaptured): (Option<String>, Option<String>),
) -> Result<bool, String> {
    if let Some(err) = uncaptured {
        return Err(format!(
            "GPU uncaptured error while querying surface capabilities: {err}"
        ));
    }
    Ok(lost.is_some())
}

/// Outcome of dispatching an asynchronous GPU device callback into the health mutex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceCallbackOutcome {
    IgnoredStaleGeneration,
    RecordedActiveGeneration,
    PoisonedLock,
}

/// Shared wakeup callback type invoked when an asynchronous GPU device error or loss occurs.
pub type DeviceWakeupCallback = Arc<dyn Fn() + Send + Sync>;

#[cfg(any(feature = "gpu", test))]
#[derive(Clone)]
struct DeviceCallbackRegistration {
    health: std::sync::Weak<Mutex<DeviceHealth>>,
    generation: u64,
    wakeup: DeviceWakeupCallback,
}

#[cfg(any(feature = "gpu", test))]
impl DeviceCallbackRegistration {
    fn record(&self, update: impl FnOnce(&mut DeviceHealth, u64) -> bool) {
        if let Some(health) = self.health.upgrade() {
            dispatch_device_health_callback(&health, &self.wakeup, |h| {
                h.current_generation == self.generation && update(h, self.generation)
            });
        }
    }
}

/// Each device owns its health allocation. Failed builds drop the candidate and retire its
/// weak callbacks, even if a later attempt uses the same numeric generation.
#[cfg(any(feature = "gpu", test))]
fn build_with_device_health<T>(
    active: &Mutex<DeviceHealth>,
    wakeup: &DeviceWakeupCallback,
    build: impl FnOnce(Arc<Mutex<DeviceHealth>>, DeviceCallbackRegistration) -> Result<T, String>,
) -> Result<T, String> {
    let generation = {
        let old = lock_device_health(active)?;
        old.check_uncaptured_error()?;
        old.current_generation.wrapping_add(1)
    };
    let candidate = Arc::new(Mutex::new(DeviceHealth::new(generation)));
    let published = Arc::new(std::sync::OnceLock::<DeviceWakeupCallback>::new());
    let notify = Arc::clone(&published);
    let callbacks = DeviceCallbackRegistration {
        health: Arc::downgrade(&candidate),
        generation,
        wakeup: Arc::new(move || {
            if let Some(wake) = notify.get() {
                wake();
            }
        }),
    };
    let result = build(Arc::clone(&candidate), callbacks);

    // Serialize publication with both sets of callbacks. An active fatal error arriving
    // during construction still wins. Candidate faults fail the build before publication.
    let mut old = lock_device_health(active)?;
    old.check_uncaptured_error()?;
    if result.is_ok() {
        let new = lock_device_health(&candidate)?;
        check_init_device_health(new.device_lost.as_deref(), new.uncaptured_error.as_deref())?;
        old.advance_generation();
        published.get_or_init(|| Arc::clone(wakeup));
    }
    result
}

/// Dispatch an asynchronous GPU uncaptured-error or device-lost callback, distinguishing stale
/// generation notifications from active updates and poisoned locks (including the first call
/// that itself unwinds while holding the mutex). Both active faults and poisoned locks invoke
/// `wakeup` outside the mutex so an idle `ControlFlow::Wait` event loop wakes up and exits
/// fatally even when minimized.
pub fn dispatch_device_health_callback<F>(
    health: &Mutex<DeviceHealth>,
    wakeup: &DeviceWakeupCallback,
    record: F,
) -> DeviceCallbackOutcome
where
    F: FnOnce(&mut DeviceHealth) -> bool,
{
    let outcome =
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match health.lock() {
            Ok(mut guard) => {
                if record(&mut guard) {
                    DeviceCallbackOutcome::RecordedActiveGeneration
                } else {
                    DeviceCallbackOutcome::IgnoredStaleGeneration
                }
            }
            Err(_) => DeviceCallbackOutcome::PoisonedLock,
        })) {
            Ok(outcome) => outcome,
            Err(payload) => {
                // `guard` has already dropped and unlocked (poisoning `health`); dispose the caught
                // panic payload safely before notifying the event loop on the unified termination path.
                drop_silencing_panics(payload);
                DeviceCallbackOutcome::PoisonedLock
            }
        };
    if matches!(
        outcome,
        DeviceCallbackOutcome::RecordedActiveGeneration | DeviceCallbackOutcome::PoisonedLock
    ) {
        wakeup();
    }
    outcome
}

/// Outcome of configuring a newly created surface against queried adapter capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceRecreationOutcome<S> {
    Configured(S),
    RecreateDeviceAndSurface,
}

/// Backend seam shared by production `GpuWindowRenderer::recreate_surface` (when the `gpu`
/// feature is enabled) and headless unit-test mocks so empty surface capabilities during
/// `Lost` recovery classify uncaptured errors, device loss, and genuinely unsupported formats
/// identically without ever configuring or acquiring an invalid surface.
pub trait SurfaceRecreationBackend {
    type Format: Copy + PartialEq;
    type Surface;

    fn preferred_formats(&self) -> &[Self::Format];
    fn query_available_formats(&self) -> Vec<Self::Format>;
    fn read_health(&self) -> Result<(Option<String>, Option<String>), String>;
    fn configure_with_format(&mut self, format: Self::Format) -> Self::Surface;
}

/// Classify device health after the format query and again after configuring the surface.
pub fn drive_surface_recreation_configure<B: SurfaceRecreationBackend>(
    backend: &mut B,
) -> Result<SurfaceRecreationOutcome<B::Surface>, String> {
    let available = backend.query_available_formats();
    if lost_during_capability_query(backend.read_health()?)? {
        return Ok(SurfaceRecreationOutcome::RecreateDeviceAndSurface);
    }
    let preferred = backend.preferred_formats();
    let Some(format) = available
        .iter()
        .copied()
        .find(|fmt| preferred.contains(fmt))
    else {
        return Err("GPU window surface does not support Rgba8Unorm or Bgra8Unorm".to_string());
    };
    let surface = backend.configure_with_format(format);
    let (lost, uncaptured) = backend.read_health()?;
    if check_post_reconfigure_health(lost.as_deref(), uncaptured.as_deref())?.is_some() {
        return Ok(SurfaceRecreationOutcome::RecreateDeviceAndSurface);
    }
    Ok(SurfaceRecreationOutcome::Configured(surface))
}

#[cfg(any(feature = "gpu", test))]
trait LostSurfaceBackend {
    type RawSurface;

    fn probe_support(&self, raw: &Self::RawSurface) -> bool;
    fn active_health(&self) -> Result<(Option<String>, Option<String>), String>;
    fn configure_current(
        &mut self,
        raw: Self::RawSurface,
    ) -> Result<SurfaceRecreationOutcome<()>, String>;
    fn switch_adapter(&mut self, raw: Self::RawSurface) -> Result<(), String>;
    fn rebuild_device_and_surface(&mut self) -> Result<(), String>;
}

#[cfg(any(feature = "gpu", test))]
fn recover_lost_surface<B: LostSurfaceBackend>(
    backend: &mut B,
    raw: B::RawSurface,
) -> Result<(), String> {
    // On native wgpu the support probe queries capabilities and folds errors into false.
    let supported = backend.probe_support(&raw);
    if lost_during_capability_query(backend.active_health()?)? {
        drop(raw);
    } else if !supported {
        return backend.switch_adapter(raw);
    } else if let SurfaceRecreationOutcome::Configured(()) = backend.configure_current(raw)? {
        return Ok(());
    }
    backend.rebuild_device_and_surface()
}

/// Outcome of the unified surface reconfiguration + optional acquire step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconfigureStepOutcome<T> {
    Skipped,
    NeedsRedraw,
    RecreateDeviceAndSurface,
    Acquired(T),
}

/// Backend seam shared by production `GpuWindowRenderer` (when the `gpu` feature is enabled)
/// and headless unit-test mocks so explicit `resize()`, implicit resize in `render_frame()`,
/// and `CurrentSurfaceTexture::Outdated` recovery all execute the exact same format-renegotiation,
/// target/blitter rebuild, and post-configure health check sequence.
pub trait ReconfigureBackend {
    type Format: Copy + PartialEq;
    type Acquired;

    fn current_size(&self) -> (u32, u32);
    fn current_format(&self) -> Self::Format;
    fn preferred_formats(&self) -> &[Self::Format];
    fn query_available_formats(&self) -> Vec<Self::Format>;
    fn read_health(&self) -> Result<(Option<String>, Option<String>), String>;
    fn apply_reconfigure(
        &mut self,
        width: u32,
        height: u32,
        plan: OutdatedReconfigurePlan<Self::Format>,
    );
    fn acquire_texture(&self) -> Self::Acquired;
}

/// Unified surface reconfiguration driver shared by explicit `resize()`, implicit resize in
/// `render_frame()`, and `CurrentSurfaceTexture::Outdated` recovery.
pub fn drive_surface_reconfigure<B: ReconfigureBackend>(
    backend: &mut B,
    width: u32,
    height: u32,
    max_dim: u32,
    force_reconfigure: bool,
    acquire_after: bool,
) -> Result<ReconfigureStepOutcome<B::Acquired>, String> {
    let (lost_before, uncaptured_before) = backend.read_health()?;
    match plan_surface_recovery(
        width,
        height,
        max_dim,
        true,
        lost_before.as_deref(),
        uncaptured_before.as_deref(),
    ) {
        SurfaceRecoveryPlan::SkipFrame => return Ok(ReconfigureStepOutcome::Skipped),
        SurfaceRecoveryPlan::Fatal(msg) => return Err(msg),
        SurfaceRecoveryPlan::RecreateDeviceAndSurface => {
            return Ok(ReconfigureStepOutcome::RecreateDeviceAndSurface);
        }
        SurfaceRecoveryPlan::RecreateSurface | SurfaceRecoveryPlan::Proceed => {}
    }

    let (cur_w, cur_h) = backend.current_size();
    let needs_reconfigure = force_reconfigure || cur_w != width || cur_h != height;
    if needs_reconfigure {
        let available = backend.query_available_formats();
        if lost_during_capability_query(backend.read_health()?)? {
            return Ok(ReconfigureStepOutcome::RecreateDeviceAndSurface);
        }
        let plan = plan_outdated_surface_reconfigure(
            cur_w,
            cur_h,
            width,
            height,
            backend.current_format(),
            &available,
            backend.preferred_formats(),
        )?;

        backend.apply_reconfigure(width, height, plan);

        let (lost_after, uncaptured_after) = backend.read_health()?;
        if let Some(status) =
            check_post_reconfigure_health(lost_after.as_deref(), uncaptured_after.as_deref())?
        {
            return Ok(match status {
                FrameStatus::Skipped => ReconfigureStepOutcome::Skipped,
                _ => ReconfigureStepOutcome::NeedsRedraw,
            });
        }
    }

    if acquire_after {
        Ok(ReconfigureStepOutcome::Acquired(backend.acquire_texture()))
    } else if needs_reconfigure {
        Ok(ReconfigureStepOutcome::NeedsRedraw)
    } else {
        Ok(ReconfigureStepOutcome::Skipped)
    }
}

/// Lifecycle helper ensuring both initial GPU instance creation and post-device-loss recreation
/// receive the exact same owning window display handle.
pub struct DisplayInstanceLifecycle<D, I> {
    display: D,
    instance: I,
}

impl<D: Clone, I> DisplayInstanceLifecycle<D, I> {
    pub fn init<F>(display: D, mut create_instance: F) -> Result<Self, String>
    where
        F: FnMut(D) -> Result<I, String>,
    {
        let instance = create_instance(display.clone())?;
        Ok(Self { display, instance })
    }

    pub fn instance(&self) -> &I {
        &self.instance
    }

    pub fn display(&self) -> &D {
        &self.display
    }

    pub fn recreate<F>(&mut self, mut create_instance: F) -> Result<(), String>
    where
        F: FnMut(D) -> Result<I, String>,
    {
        let fresh = create_instance(self.display.clone())?;
        self.instance = fresh;
        Ok(())
    }

    /// Atomically build a replacement instance (from the original owning display handle) and its
    /// dependent device/surface state before replacing `self.instance`, so a failed rebuild leaves
    /// the prior instance intact. Shared directly by production device recreation and unit tests.
    pub fn rebuild_with_factory<R, FInst, FState>(
        &mut self,
        create_instance: FInst,
        build_state: FState,
    ) -> Result<R, String>
    where
        FInst: FnOnce(D) -> Result<I, String>,
        FState: FnOnce(&I) -> Result<R, String>,
    {
        let fresh = create_instance(self.display.clone())?;
        let state = build_state(&fresh)?;
        self.instance = fresh;
        Ok(state)
    }
}

thread_local! {
    static SUPPRESS_PANIC_HOOK: Cell<bool> = const { Cell::new(false) };
}

static PANIC_HOOK_INIT: Once = Once::new();

fn ensure_suppressible_panic_hook() {
    PANIC_HOOK_INIT.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let suppressed = SUPPRESS_PANIC_HOOK.with(Cell::get);
            if !suppressed {
                prev(info);
            }
        }));
    });
}

struct PanicHookSuppressor {
    previous: bool,
}

impl PanicHookSuppressor {
    fn new() -> Self {
        ensure_suppressible_panic_hook();
        let previous = SUPPRESS_PANIC_HOOK.with(|flag| {
            let old = flag.get();
            flag.set(true);
            old
        });
        Self { previous }
    }
}

impl Drop for PanicHookSuppressor {
    fn drop(&mut self) {
        SUPPRESS_PANIC_HOOK.with(|flag| flag.set(self.previous));
    }
}

// A caught payload can itself panic on drop. Bound cleanup just as weft-runtime does:
// a recursively panicking destructor must never escape the original error boundary.
fn drop_silencing_panics<T>(value: T) {
    if let Err(payload) = catch_unwind(AssertUnwindSafe(move || drop(value))) {
        if let Err(nested) = catch_unwind(AssertUnwindSafe(move || drop(payload))) {
            std::mem::forget(nested);
        }
    }
}

fn panic_payload_to_string(payload: Box<dyn std::any::Any + Send>) -> String {
    let message = if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic payload".to_string()
    };
    drop_silencing_panics(payload);
    message
}

/// Guard platform/GPU startup and device-recreation calls against upstream panics (such as
/// `winit` X11 missing-extension `.expect()` or `wgpu-hal` EGL 1.5 `.expect()`), suppressing
/// the default panic hook only on the current thread while preserving normal panic reporting on
/// all other threads.
pub fn run_with_suppressed_panic_hook<T, E, F>(context: &str, f: F) -> Result<T, String>
where
    E: fmt::Display,
    F: FnOnce() -> Result<T, E>,
{
    let _guard = PanicHookSuppressor::new();
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(val)) => Ok(val),
        Ok(Err(e)) => {
            let message = catch_unwind(AssertUnwindSafe(|| e.to_string()))
                .unwrap_or_else(panic_payload_to_string);
            drop_silencing_panics(e);
            Err(format!("{context}: {message}"))
        }
        Err(payload) => Err(format!("{context}: {}", panic_payload_to_string(payload))),
    }
}

#[cfg(feature = "gpu")]
fn compute_font_embolden(
    embolden_requested: bool,
    has_wght_variation: bool,
    font_size: f32,
) -> FontEmbolden {
    let strength = synthetic_embolden_strength(embolden_requested, has_wght_variation, font_size);
    if strength > 0.0 {
        FontEmbolden::new(Diagonal2::new(strength, strength))
    } else {
        FontEmbolden::default()
    }
}

#[cfg(feature = "gpu")]
fn floor_char_boundary(text: &str, byte: usize) -> usize {
    let mut idx = byte.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

#[cfg(feature = "gpu")]
fn line_left_offset(layout: &Layout<()>) -> f32 {
    layout.get(0).map_or(0.0, |line| {
        line.metrics().offset + line.metrics().inline_min_coord
    })
}

/// Logical pixels by which the clip of a [`PaintCommand::DrawText`] reaches past each side of its
/// rectangle, on an axis where the text fits. Parley rounds a font's ascent and descent to whole
/// pixels and a glyph may have a negative side bearing, so the ink of text that fits its layout box
/// can lie just outside the box.
#[cfg(feature = "gpu")]
const TEXT_CLIP_MARGIN: f32 = 1.0;

/// The clip of a [`PaintCommand::DrawText`]: `rect`, larger by [`TEXT_CLIP_MARGIN`] on both sides
/// of each axis on which `layout` fits it. Overflow is cut at `rect` itself.
#[cfg(feature = "gpu")]
fn text_clip(layout: &Layout<()>, rect: Rect) -> Rect {
    let margin = |fits: bool| if fits { TEXT_CLIP_MARGIN } else { 0.0 };
    // `width` excludes hanging whitespace, which has no ink.
    let x = margin(layout.width() <= rect.width);
    let y = margin(layout.height() <= rect.height);
    Rect {
        x: rect.x - x,
        y: rect.y - y,
        width: rect.width + 2.0 * x,
        height: rect.height + 2.0 * y,
    }
}

#[cfg(feature = "gpu")]
fn encode_layout_glyphs(
    scene: &mut Scene,
    layout: &Layout<()>,
    clip: Rect,
    origin_x: f32,
    origin_y: f32,
    color: Color,
    scale_factor: f64,
) {
    let scale = Affine::scale(scale_factor);
    let base_transform = scale * Affine::translate((f64::from(origin_x), f64::from(origin_y)));
    let brush = color.to_peniko();

    scene.push_clip_layer(Fill::NonZero, scale, &kurbo_rect(clip));
    for line in layout.lines() {
        for item in line.items() {
            if let PositionedLayoutItem::GlyphRun(glyph_run) = item {
                let run = glyph_run.run();
                let font = run.font();
                let font_size = run.font_size();
                let synthesis = run.synthesis();
                let has_wght = synthesis
                    .variation_settings()
                    .iter()
                    .any(|(tag, _)| &tag.to_be_bytes() == b"wght");
                let embolden = compute_font_embolden(synthesis.embolden(), has_wght, font_size);
                let coords: Vec<i16> = run
                    .normalized_coords()
                    .iter()
                    .map(|c| c.to_bits())
                    .collect();

                scene
                    .draw_glyphs(font)
                    .font_size(font_size)
                    .font_embolden(embolden)
                    .transform(base_transform)
                    .normalized_coords(&coords)
                    .brush(brush)
                    .hint(true)
                    .draw(
                        Fill::NonZero,
                        glyph_run.positioned_glyphs().map(|g| Glyph {
                            id: g.id,
                            x: g.x,
                            y: g.y,
                        }),
                    );
            }
        }
    }
    scene.pop_layer();
}

/// Shared text shaping & measurement engine powered by `parley` + system fonts.
#[cfg(feature = "gpu")]
pub struct TextEngine {
    font_cx: FontContext,
    layout_cx: LayoutContext<()>,
    cache: text_cache::TextCache,
    /// Calls of `build_layout`.
    #[cfg(test)]
    builds: usize,
}

#[cfg(feature = "gpu")]
impl Default for TextEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "gpu")]
impl TextEngine {
    pub fn new() -> Self {
        Self {
            font_cx: FontContext::new(),
            layout_cx: LayoutContext::new(),
            cache: text_cache::TextCache::new(),
            #[cfg(test)]
            builds: 0,
        }
    }

    /// Call once at the end of every redraw.
    ///
    /// Drops the cached layout of every text not used since the previous call. If no text at all
    /// was used since then, as while a window is minimized, everything is kept.
    pub fn end_frame(&mut self) {
        self.cache.end_frame();
    }

    fn build_layout(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        max_width: Option<f32>,
        align: TextAlign,
    ) -> Layout<()> {
        #[cfg(test)]
        {
            self.builds += 1;
        }
        let mut builder = self
            .layout_cx
            .ranged_builder(&mut self.font_cx, text, 1.0, true);
        builder.push_default(StyleProperty::FontSize(font_size));
        builder.push_default(StyleProperty::FontWeight(weight.to_parley()));
        builder.push_default(StyleProperty::FontFamily(FontFamily::from(
            GenericFamily::SansSerif,
        )));

        let mut layout = builder.build(text);
        text_cache::break_layout(&mut layout, max_width, align);
        layout
    }

    /// The cache entry of a text. A text not in the cache is shaped and broken as asked for.
    fn cached(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        max_width: Option<f32>,
        align: TextAlign,
    ) -> &mut text_cache::Entry {
        let style = (font_size.to_bits(), weight);
        if !self.cache.contains(style, text) {
            let layout = self.build_layout(text, font_size, weight, max_width, align);
            self.cache.insert(style, text, layout, max_width, align);
        }
        self.cache
            .get_mut(style, text)
            .expect("the text was found or inserted above")
    }

    /// The layout of `text` as one line, with no width limit and start alignment.
    fn line_layout(&mut self, text: &str, font_size: f32, weight: FontWeight) -> &Layout<()> {
        self.cached(text, font_size, weight, None, TextAlign::Left)
            .broken(None, TextAlign::Left)
    }

    /// Measure natural bounding size of a text run in logical pixels.
    pub fn measure(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        max_width: Option<f32>,
    ) -> Size {
        let entry = self.cached(text, font_size, weight, max_width, TextAlign::Left);
        if let Some(size) = entry.size(max_width) {
            return size;
        }
        let layout = entry.broken(max_width, TextAlign::Left);
        let size = Size {
            width: layout.width().ceil().max(1.0),
            height: layout.height().ceil().max(font_size * 1.25),
        };
        entry.remember_size(max_width, size);
        size
    }

    /// Visual width of `text` laid out as a single line, including trailing spaces.
    pub fn line_width(&mut self, text: &str, font_size: f32, weight: FontWeight) -> f32 {
        if !font_size.is_finite() || font_size <= 0.0 {
            return 0.0;
        }
        let layout = self.line_layout(text, font_size, weight);
        let w = layout.full_width();
        if w.is_finite() {
            w.max(0.0)
        } else {
            0.0
        }
    }

    /// X position of the caret at `byte` (downstream place), measured from the line's left edge.
    ///
    /// An offset past the end counts as the end, and an offset inside a UTF-8 scalar rounds down
    /// to its start.
    pub fn line_caret_x(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        byte: usize,
    ) -> f32 {
        if !font_size.is_finite() || font_size <= 0.0 {
            return 0.0;
        }
        let layout = self.line_layout(text, font_size, weight);
        let line_left = line_left_offset(layout);
        let clamped = floor_char_boundary(text, byte);
        let cursor = Cursor::from_byte_index(layout, clamped, Affinity::Downstream);
        let x = cursor.geometry(layout, 0.0).x0 as f32 - line_left;
        if x.is_finite() {
            x.max(0.0)
        } else {
            0.0
        }
    }

    /// Byte offset of the char boundary nearest to `x` (measured from the line's left edge).
    ///
    /// Returns `None` when `x` is not finite, `font_size` is invalid, or the layout has no line.
    pub fn line_boundary_at(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        x: f32,
    ) -> Option<usize> {
        if !x.is_finite() || !font_size.is_finite() || font_size <= 0.0 {
            return None;
        }
        let layout = self.line_layout(text, font_size, weight);
        let line = layout.get(0)?;
        let metrics = line.metrics();
        let line_left = metrics.offset + metrics.inline_min_coord;
        let mid_y = (metrics.block_min_coord + metrics.block_max_coord) * 0.5;
        let query_x = (x + line_left).clamp(f32::MIN, f32::MAX);
        let cursor = Cursor::from_point(layout, query_x, mid_y);
        Some(floor_char_boundary(text, cursor.index()))
    }

    /// Visual x extents of every cluster that contains a byte of `range`, measured from the
    /// line's left edge, sorted by x with touching or overlapping extents merged.
    pub fn line_spans(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        range: Range<usize>,
    ) -> Vec<(f32, f32)> {
        if !font_size.is_finite() || font_size <= 0.0 {
            return Vec::new();
        }
        let start = range.start.min(text.len());
        let end = range.end.min(text.len());
        if start >= end {
            return Vec::new();
        }
        let layout = self.line_layout(text, font_size, weight);
        let Some(line) = layout.get(0) else {
            return Vec::new();
        };
        let mut raw: Vec<(f32, f32)> = Vec::new();
        let mut run_offset = 0.0_f32;
        for run in line.runs() {
            let mut offset = run_offset;
            for cluster in run.visual_clusters() {
                let advance = cluster.advance();
                let x0 = offset;
                let x1 = offset + advance;
                offset = x1;
                let c_range = cluster.text_range();
                if c_range.start < end && start < c_range.end {
                    let lo = x0.min(x1).max(0.0);
                    let hi = x0.max(x1).max(lo);
                    if hi > lo && lo.is_finite() && hi.is_finite() {
                        raw.push((lo, hi));
                    }
                }
            }
            run_offset += run.advance();
        }
        raw.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
        let mut merged: Vec<(f32, f32)> = Vec::with_capacity(raw.len());
        for (lo, hi) in raw {
            if let Some(last) = merged.last_mut() {
                if lo <= last.1 {
                    last.1 = last.1.max(hi);
                    continue;
                }
            }
            merged.push((lo, hi));
        }
        merged
    }

    /// Build the Parley layout used on the paint path for a [`PaintCommand::DrawText`] command.
    fn layout_for_draw_text(&mut self, cmd: &PaintCommand) -> Option<&Layout<()>> {
        let PaintCommand::DrawText {
            wrap_width,
            text,
            font_size,
            weight,
            align,
            ..
        } = cmd
        else {
            return None;
        };
        let width = Some(*wrap_width);
        Some(
            self.cached(text, *font_size, *weight, width, *align)
                .broken(width, *align),
        )
    }

    /// Encode shaped vector glyphs directly into a `vello::Scene`.
    fn encode_text(&mut self, scene: &mut Scene, cmd: &PaintCommand, scale_factor: f64) {
        let PaintCommand::DrawText { rect, color, .. } = cmd else {
            return;
        };
        if rect.width <= 0.0 || rect.height <= 0.0 {
            return;
        }
        let Some(layout) = self.layout_for_draw_text(cmd) else {
            return;
        };

        let y_offset = ((rect.height - layout.height()).max(0.0)) * 0.5;
        encode_layout_glyphs(
            scene,
            layout,
            text_clip(layout, *rect),
            rect.x,
            rect.y + y_offset,
            *color,
            scale_factor,
        );
    }

    /// Encode a single-line [`PaintCommand::DrawTextLine`] into a `vello::Scene`.
    fn encode_text_line(&mut self, scene: &mut Scene, cmd: &PaintCommand, scale_factor: f64) {
        let PaintCommand::DrawTextLine {
            rect,
            offset_x,
            text,
            font_size,
            weight,
            color,
        } = cmd
        else {
            return;
        };
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.width.is_finite()
            || !rect.height.is_finite()
            || !offset_x.is_finite()
            || !font_size.is_finite()
            || *font_size <= 0.0
            || rect.width <= 0.0
            || rect.height <= 0.0
        {
            return;
        }
        let layout = self.line_layout(text, *font_size, *weight);
        let line_left = line_left_offset(layout);
        let y_offset = (rect.height - layout.height()) * 0.5;
        encode_layout_glyphs(
            scene,
            layout,
            *rect,
            rect.x - *offset_x - line_left,
            rect.y + y_offset,
            *color,
            scale_factor,
        );
    }
}

#[cfg(feature = "gpu")]
#[derive(Clone)]
enum WindowDisplaySource {
    Owned(OwnedDisplayHandle),
    Window(Arc<Window>),
}

#[cfg(feature = "gpu")]
impl WindowDisplaySource {
    fn to_wgpu_display(&self) -> Box<dyn wgpu::wgt::WgpuHasDisplayHandle> {
        match self {
            Self::Owned(handle) => Box::new(handle.clone()),
            Self::Window(window) => Box::new(Arc::clone(window)),
        }
    }
}

#[cfg(feature = "gpu")]
struct ActiveGpuDevice {
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    health: Arc<Mutex<DeviceHealth>>,
}

#[cfg(feature = "gpu")]
struct ActiveRenderSurface {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    #[allow(dead_code)]
    target_texture: wgpu::Texture,
    target_view: wgpu::TextureView,
    blitter: wgpu::util::TextureBlitter,
}

#[cfg(feature = "gpu")]
const SUPPORTED_SURFACE_FORMATS: [wgpu::TextureFormat; 2] = [
    wgpu::TextureFormat::Rgba8Unorm,
    wgpu::TextureFormat::Bgra8Unorm,
];

#[cfg(feature = "gpu")]
struct WgpuSurfaceReconfigureBackend<'a> {
    gpu: &'a ActiveGpuDevice,
    surface: &'a mut ActiveRenderSurface,
}

#[cfg(feature = "gpu")]
impl ReconfigureBackend for WgpuSurfaceReconfigureBackend<'_> {
    type Format = wgpu::TextureFormat;
    type Acquired = wgpu::CurrentSurfaceTexture;

    fn current_size(&self) -> (u32, u32) {
        (self.surface.config.width, self.surface.config.height)
    }

    fn current_format(&self) -> Self::Format {
        self.surface.config.format
    }

    fn preferred_formats(&self) -> &[Self::Format] {
        &SUPPORTED_SURFACE_FORMATS
    }

    fn query_available_formats(&self) -> Vec<Self::Format> {
        self.surface
            .surface
            .get_capabilities(&self.gpu.adapter)
            .formats
    }

    fn read_health(&self) -> Result<(Option<String>, Option<String>), String> {
        read_device_health_snapshot(&self.gpu.health)
    }

    fn apply_reconfigure(
        &mut self,
        width: u32,
        height: u32,
        plan: OutdatedReconfigurePlan<Self::Format>,
    ) {
        if plan.rebuild_targets {
            let (target_texture, target_view) =
                GpuWindowRenderer::create_targets(width, height, &self.gpu.device);
            self.surface.target_texture = target_texture;
            self.surface.target_view = target_view;
            self.surface.config.width = width;
            self.surface.config.height = height;
        }
        if plan.rebuild_blitter {
            self.surface.config.format = plan.target_format;
            self.surface.blitter =
                wgpu::util::TextureBlitter::new(&self.gpu.device, plan.target_format);
        }
        self.surface
            .surface
            .configure(&self.gpu.device, &self.surface.config);
    }

    fn acquire_texture(&self) -> Self::Acquired {
        self.surface.surface.get_current_texture()
    }
}

/// A stage of [`GpuWindowRenderer::render_frame`], reported to its observer as it begins
/// (RFC 0013 Stages). The renderer reads no clock.
#[cfg(feature = "gpu")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderStage {
    /// Reconfiguring the surface and acquiring its texture.
    Acquire,
    /// Turning the paint list into a Vello scene.
    Encode,
    /// `render_to_texture`, the blit and the queue submission.
    Submit,
    /// Presenting the texture.
    Present,
}

#[cfg(feature = "gpu")]
fn notify_stage(observer: &mut Option<&mut dyn FnMut(RenderStage)>, stage: RenderStage) {
    if let Some(observer) = observer {
        observer(stage);
    }
}

/// Native GPU window renderer backed by `wgpu` + `vello` compute shaders.
#[cfg(feature = "gpu")]
pub struct GpuWindowRenderer {
    window: Arc<Window>,
    display_instance: DisplayInstanceLifecycle<WindowDisplaySource, wgpu::Instance>,
    gpu: ActiveGpuDevice,
    surface: Option<ActiveRenderSurface>,
    renderer: Renderer,
    wakeup: DeviceWakeupCallback,
    max_texture_dim: u32,
    scene: Scene,
}

#[cfg(feature = "gpu")]
impl GpuWindowRenderer {
    pub fn new(window: Arc<Window>) -> Result<Self, String> {
        Self::new_with_wakeup(window, Arc::new(|| {}))
    }

    pub fn new_with_wakeup(
        window: Arc<Window>,
        wakeup: DeviceWakeupCallback,
    ) -> Result<Self, String> {
        let display_source = WindowDisplaySource::Window(Arc::clone(&window));
        Self::new_with_display_source(window, display_source, wakeup)
    }

    /// Initialize GPU renderer with the window's owning event-loop [`OwnedDisplayHandle`],
    /// preserving the platform display handle across both initial `wgpu::Instance` creation
    /// and post-device-loss recreation (required on Wayland/EGL).
    pub fn new_with_display_and_wakeup(
        window: Arc<Window>,
        display: OwnedDisplayHandle,
        wakeup: DeviceWakeupCallback,
    ) -> Result<Self, String> {
        Self::new_with_display_source(window, WindowDisplaySource::Owned(display), wakeup)
    }

    fn new_with_display_source(
        window: Arc<Window>,
        display_source: WindowDisplaySource,
        wakeup: DeviceWakeupCallback,
    ) -> Result<Self, String> {
        run_with_suppressed_panic_hook("GPU initialization failed", || {
            let display_instance = DisplayInstanceLifecycle::init(display_source, |src| {
                Ok(Self::create_wgpu_instance(&src))
            })?;
            let size = window.inner_size();

            let (gpu, renderer, max_texture_dim, surface) = Self::init_device_and_surface(
                display_instance.instance(),
                &window,
                size.width,
                size.height,
                &Mutex::new(DeviceHealth::default()),
                &wakeup,
            )?;

            Ok::<Self, String>(Self {
                window,
                display_instance,
                gpu,
                surface,
                renderer,
                wakeup,
                max_texture_dim,
                scene: Scene::new(),
            })
        })
    }

    /// Human-readable description of the active GPU adapter name and `wgpu` backend.
    pub fn adapter_summary(&self) -> String {
        let info = self.gpu.adapter.get_info();
        format!("{} ({:?})", info.name, info.backend)
    }

    // The wgpu instance setup, device request, intermediate Rgba8Unorm target creation, and
    // swapchain surface configuration/resize helpers below (`create_wgpu_instance`,
    // `request_gpu_device`, `create_targets`, `configure_active_surface`) are adapted from
    // Vello's `src/util.rs` (v0.12.0), dual-licensed under Apache-2.0 OR MIT:
    //
    //   Copyright 2020 the Vello Authors
    //   Copyright 2022 the Vello Authors
    //   SPDX-License-Identifier: Apache-2.0 OR MIT
    //
    // Upstream MIT License Notice (Vello `LICENSE-MIT`):
    //   Permission is hereby granted, free of charge, to any person obtaining a copy of this
    //   software and associated documentation files (the "Software"), to deal in the Software
    //   without restriction, including without limitation the rights to use, copy, modify, merge,
    //   publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons
    //   to whom the Software is furnished to do so, subject to the following conditions:
    //
    //   The above copyright notice and this permission notice shall be included in all copies or
    //   substantial portions of the Software.
    //
    //   THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED,
    //   INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR
    //   PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE
    //   FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
    //   OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
    //   DEALINGS IN THE SOFTWARE.
    //
    // Adaptations for Weft:
    // - Passes the window's owning display handle (`OwnedDisplayHandle` / `Arc<Window>`) to
    //   `InstanceDescriptor::display` on both initial creation and post-loss recreation.
    // - Single-pass `WGPU_ADAPTER_NAME` selection passing the matched `wgpu::Adapter` directly
    //   into `request_device` (eliminating `wgpu::util::initialize_adapter_from_env`'s `.expect()`
    //   panic and double-enumeration TOCTOU).
    // - Immediate uncaptured-error and device-lost callback registration before Vello compute
    //   pipeline creation, with post-initialization health verification and panic boundary.
    // - Pre-allocation dimension validation against `max_texture_dimension_2d`, unified
    //   capability-aware format/blitter reconfiguration, and generation-scoped `DeviceHealth`.
    fn create_wgpu_instance(display_source: &WindowDisplaySource) -> wgpu::Instance {
        let backends = wgpu::Backends::from_env().unwrap_or_default();
        let flags = wgpu::InstanceFlags::from_build_config().with_env();
        let memory_budget_thresholds = wgpu::MemoryBudgetThresholds::default();
        let backend_options = wgpu::BackendOptions::from_env_or_default();
        wgpu::Instance::new(wgpu::InstanceDescriptor {
            display: Some(display_source.to_wgpu_display()),
            backends,
            flags,
            memory_budget_thresholds,
            backend_options,
        })
    }

    /// Select a compatible GPU adapter in a single pass. When `WGPU_ADAPTER_NAME` is set,
    /// returns the exact matched `wgpu::Adapter` directly without re-enumerating adapters
    /// or calling `wgpu`'s panicking `expect` helper.
    fn select_compatible_adapter(
        instance: &wgpu::Instance,
        surface: &wgpu::Surface<'_>,
    ) -> Result<wgpu::Adapter, String> {
        if let Ok(desired) = std::env::var("WGPU_ADAPTER_NAME") {
            let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()));
            let compatible = adapters
                .into_iter()
                .filter(|a| a.is_surface_supported(surface))
                .map(|a| (a.get_info().name, a));
            return select_adapter_by_name(Some(&desired), compatible)?
                .ok_or_else(|| "no compatible GPU adapter found for window surface".to_string());
        }

        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::from_env().unwrap_or_default(),
            compatible_surface: Some(surface),
            ..Default::default()
        }))
        .map_err(|e| format!("no compatible GPU adapter found for window surface: {e}"))
    }

    fn request_gpu_device(
        adapter: wgpu::Adapter,
        health: Arc<Mutex<DeviceHealth>>,
    ) -> Result<ActiveGpuDevice, String> {
        let maybe_features = wgpu::Features::CLEAR_TEXTURE | wgpu::Features::PIPELINE_CACHE;
        let required_features = adapter.features() & maybe_features;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("weft_gpu_device"),
            required_features,
            required_limits: wgpu::Limits::default(),
            ..Default::default()
        }))
        .map_err(|e| format!("failed to request GPU device: {e}"))?;
        Ok(ActiveGpuDevice {
            adapter,
            device,
            queue,
            health,
        })
    }

    fn create_targets(
        width: u32,
        height: u32,
        device: &wgpu::Device,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let target_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("weft_vello_target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            format: wgpu::TextureFormat::Rgba8Unorm,
            view_formats: &[],
        });
        let target_view = target_texture.create_view(&wgpu::TextureViewDescriptor::default());
        (target_texture, target_view)
    }

    fn configure_active_surface_with_format(
        gpu: &ActiveGpuDevice,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> ActiveRenderSurface {
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width,
            height,
            present_mode: wgpu::PresentMode::AutoVsync,
            color_space: wgpu::SurfaceColorSpace::Auto,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: vec![],
        };
        let (target_texture, target_view) = Self::create_targets(width, height, &gpu.device);
        let blitter = wgpu::util::TextureBlitter::new(&gpu.device, format);
        surface.configure(&gpu.device, &config);
        ActiveRenderSurface {
            surface,
            config,
            target_texture,
            target_view,
            blitter,
        }
    }

    fn configure_active_surface_classified(
        gpu: &ActiveGpuDevice,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
    ) -> Result<SurfaceRecreationOutcome<ActiveRenderSurface>, String> {
        struct WgpuSurfaceRecreationBackend<'a> {
            gpu: &'a ActiveGpuDevice,
            surface: Option<wgpu::Surface<'static>>,
            width: u32,
            height: u32,
        }

        impl SurfaceRecreationBackend for WgpuSurfaceRecreationBackend<'_> {
            type Format = wgpu::TextureFormat;
            type Surface = ActiveRenderSurface;

            fn preferred_formats(&self) -> &[Self::Format] {
                &[
                    wgpu::TextureFormat::Rgba8Unorm,
                    wgpu::TextureFormat::Bgra8Unorm,
                ]
            }

            fn query_available_formats(&self) -> Vec<Self::Format> {
                self.surface
                    .as_ref()
                    .expect("raw surface present during capability query")
                    .get_capabilities(&self.gpu.adapter)
                    .formats
            }

            fn read_health(&self) -> Result<(Option<String>, Option<String>), String> {
                read_device_health_snapshot(&self.gpu.health)
            }

            fn configure_with_format(&mut self, format: Self::Format) -> Self::Surface {
                let raw = self
                    .surface
                    .take()
                    .expect("raw surface present during configure");
                GpuWindowRenderer::configure_active_surface_with_format(
                    self.gpu,
                    raw,
                    self.width,
                    self.height,
                    format,
                )
            }
        }

        let mut backend = WgpuSurfaceRecreationBackend {
            gpu,
            surface: Some(surface),
            width,
            height,
        };
        drive_surface_recreation_configure(&mut backend)
    }

    fn configure_active_surface(
        gpu: &ActiveGpuDevice,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
    ) -> Result<ActiveRenderSurface, String> {
        match Self::configure_active_surface_classified(gpu, surface, width, height)? {
            SurfaceRecreationOutcome::Configured(active) => Ok(active),
            SurfaceRecreationOutcome::RecreateDeviceAndSurface => {
                let (lost, uncaptured) = read_device_health_snapshot(&gpu.health)?;
                check_init_device_health(lost.as_deref(), uncaptured.as_deref())?;
                Err("GPU device lost while configuring window surface".to_string())
            }
        }
    }

    /// Acquire a fresh device + Vello renderer and pre-validate surface dimensions against
    /// `device.limits().max_texture_dimension_2d` BEFORE allocating target textures or
    /// configuring the swapchain. Error and device-lost handlers are attached immediately after
    /// `request_device` so Vello compute-pipeline compilation cannot hit wgpu's default panic
    /// handler, and health is re-checked once initialization completes.
    fn init_device_and_surface(
        instance: &wgpu::Instance,
        window: &Arc<Window>,
        width: u32,
        height: u32,
        device_health: &Mutex<DeviceHealth>,
        wakeup: &DeviceWakeupCallback,
    ) -> Result<(ActiveGpuDevice, Renderer, u32, Option<ActiveRenderSurface>), String> {
        let raw_surface = instance
            .create_surface(Arc::clone(window))
            .map_err(|e| format!("failed to create raw wgpu surface: {e}"))?;
        Self::build_device_for_surface(instance, raw_surface, width, height, device_health, wakeup)
    }

    fn build_device_for_surface(
        instance: &wgpu::Instance,
        raw: wgpu::Surface<'static>,
        width: u32,
        height: u32,
        active_health: &Mutex<DeviceHealth>,
        wakeup: &DeviceWakeupCallback,
    ) -> Result<(ActiveGpuDevice, Renderer, u32, Option<ActiveRenderSurface>), String> {
        build_with_device_health(active_health, wakeup, |health, callbacks| {
            let adapter = Self::select_compatible_adapter(instance, &raw)?;
            let gpu = Self::request_gpu_device(adapter, health)?;
            Self::attach_device_handlers(&gpu.device, callbacks);
            let renderer = Self::create_vello_renderer(&gpu.device)?;
            let max_dim = gpu.device.limits().max_texture_dimension_2d;
            let created = create_surface_prevalidated(
                width,
                height,
                || Ok(((), max_dim)),
                |&(), w, h| Self::configure_active_surface(&gpu, raw, w, h),
            )?;
            Ok((
                gpu,
                renderer,
                max_dim,
                created.map(|((), _, surface)| surface),
            ))
        })
    }

    fn attach_device_handlers(device: &wgpu::Device, callbacks: DeviceCallbackRegistration) {
        let errors = callbacks.clone();
        device.on_uncaptured_error(Arc::new(move |err: wgpu::Error| {
            errors.record(|h, generation| h.record_uncaptured_error(generation, err.to_string()));
        }));

        device.set_device_lost_callback(move |reason, msg| {
            callbacks.record(|h, generation| {
                h.record_device_lost(generation, format!("{reason:?}: {msg}"))
            });
        });
    }

    fn create_vello_renderer(device: &wgpu::Device) -> Result<Renderer, String> {
        Renderer::new(
            device,
            RendererOptions {
                use_cpu: false,
                antialiasing_support: AaSupport::area_only(),
                num_init_threads: NonZeroUsize::new(1),
                pipeline_cache: None,
            },
        )
        .map_err(|e| format!("failed to create vello renderer: {e}"))
    }

    fn check_health_snapshot(&self) -> Result<(Option<String>, Option<String>), String> {
        read_device_health_snapshot(&self.gpu.health)
    }

    /// Check asynchronous GPU device health independent of frame evaluation or zero window size.
    /// Returns `Err` on permanent uncaptured error or poisoned health lock, `Ok(true)` if device
    /// loss requires recovery, or `Ok(false)` when healthy.
    pub fn poll_device_health(&mut self) -> Result<bool, String> {
        let (device_lost, uncaptured) = self.check_health_snapshot()?;
        if let Some(err) = uncaptured {
            return Err(format!("GPU uncaptured error: {err}"));
        }
        if device_lost.is_some() {
            self.recreate_device_and_surface()?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<FrameStatus, String> {
        let (device_lost, uncaptured) = self.check_health_snapshot()?;
        match plan_surface_recovery(
            width,
            height,
            self.max_texture_dim,
            self.surface.is_some(),
            device_lost.as_deref(),
            uncaptured.as_deref(),
        ) {
            SurfaceRecoveryPlan::SkipFrame => Ok(FrameStatus::Skipped),
            SurfaceRecoveryPlan::Fatal(msg) => Err(msg),
            SurfaceRecoveryPlan::RecreateDeviceAndSurface => {
                self.recreate_device_and_surface()?;
                Ok(FrameStatus::NeedsRedraw)
            }
            SurfaceRecoveryPlan::RecreateSurface => {
                self.recreate_surface()?;
                Ok(FrameStatus::NeedsRedraw)
            }
            SurfaceRecoveryPlan::Proceed => {
                let outcome = {
                    let surface = self.surface.as_mut().expect("surface checked above");
                    let mut backend = WgpuSurfaceReconfigureBackend {
                        gpu: &self.gpu,
                        surface,
                    };
                    drive_surface_reconfigure(
                        &mut backend,
                        width,
                        height,
                        self.max_texture_dim,
                        false,
                        false,
                    )?
                };
                match outcome {
                    ReconfigureStepOutcome::Skipped => Ok(FrameStatus::Skipped),
                    ReconfigureStepOutcome::NeedsRedraw => Ok(FrameStatus::NeedsRedraw),
                    ReconfigureStepOutcome::RecreateDeviceAndSurface => {
                        self.recreate_device_and_surface()?;
                        Ok(FrameStatus::NeedsRedraw)
                    }
                    ReconfigureStepOutcome::Acquired(_) => Ok(FrameStatus::NeedsRedraw),
                }
            }
        }
    }

    fn recreate_surface(&mut self) -> Result<(), String> {
        // DXGI allows just one flip-model swapchain per HWND.
        self.surface = None;
        let raw = run_with_suppressed_panic_hook("failed to create raw wgpu surface", || {
            self.display_instance
                .instance()
                .create_surface(Arc::clone(&self.window))
        })?;
        recover_lost_surface(self, raw)
    }

    fn recreate_device_and_surface(&mut self) -> Result<(), String> {
        // Drop old swapchain before creating a fresh wgpu Instance & device with the same window display.
        self.surface = None;
        let size = self.window.inner_size();
        let (gpu, renderer, max_dim, new_surface) =
            run_with_suppressed_panic_hook("GPU device recreation failed", || {
                self.display_instance.rebuild_with_factory(
                    |src| Ok(Self::create_wgpu_instance(&src)),
                    |instance| {
                        Self::init_device_and_surface(
                            instance,
                            &self.window,
                            size.width,
                            size.height,
                            &self.gpu.health,
                            &self.wakeup,
                        )
                    },
                )
            })?;

        self.gpu = gpu;
        self.renderer = renderer;
        self.max_texture_dim = max_dim;
        self.surface = new_surface;
        Ok(())
    }

    /// Render and present `display_list`. `observer` is told when each [`RenderStage`] begins;
    /// an early return just stops calling it.
    pub fn render_frame(
        &mut self,
        display_list: &DisplayList,
        text_engine: &mut TextEngine,
        background: Color,
        scale_factor: f64,
        mut observer: Option<&mut dyn FnMut(RenderStage)>,
    ) -> Result<FrameStatus, String> {
        let size = self.window.inner_size();
        let (device_lost, uncaptured) = self.check_health_snapshot()?;
        match plan_surface_recovery(
            size.width,
            size.height,
            self.max_texture_dim,
            self.surface.is_some(),
            device_lost.as_deref(),
            uncaptured.as_deref(),
        ) {
            SurfaceRecoveryPlan::SkipFrame => return Ok(FrameStatus::Skipped),
            SurfaceRecoveryPlan::Fatal(msg) => return Err(msg),
            SurfaceRecoveryPlan::RecreateDeviceAndSurface => {
                self.recreate_device_and_surface()?;
                return Ok(FrameStatus::NeedsRedraw);
            }
            SurfaceRecoveryPlan::RecreateSurface => {
                self.recreate_surface()?;
                return Ok(FrameStatus::NeedsRedraw);
            }
            SurfaceRecoveryPlan::Proceed => {}
        }

        // Unified capability-aware implicit resize + post-configure health check + acquire.
        let acquire_result = {
            let surface = self.surface.as_mut().expect("surface checked above");
            let mut backend = WgpuSurfaceReconfigureBackend {
                gpu: &self.gpu,
                surface,
            };
            notify_stage(&mut observer, RenderStage::Acquire);
            drive_surface_reconfigure(
                &mut backend,
                size.width,
                size.height,
                self.max_texture_dim,
                false,
                true,
            )?
        };
        let acquire_result = match acquire_result {
            ReconfigureStepOutcome::Acquired(tex) => tex,
            ReconfigureStepOutcome::Skipped => return Ok(FrameStatus::Skipped),
            ReconfigureStepOutcome::NeedsRedraw => return Ok(FrameStatus::NeedsRedraw),
            ReconfigureStepOutcome::RecreateDeviceAndSurface => {
                self.recreate_device_and_surface()?;
                return Ok(FrameStatus::NeedsRedraw);
            }
        };

        let surface_texture = match acquire_result {
            wgpu::CurrentSurfaceTexture::Success(tex)
            | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => tex,
            wgpu::CurrentSurfaceTexture::Outdated => {
                // `CurrentSurfaceTexture::Outdated` carries no live `SurfaceTexture`; run the
                // exact same unified capability-renegotiation path with `force_reconfigure = true`.
                let latest = self.window.inner_size();
                let outcome = {
                    let surface = self.surface.as_mut().expect("surface checked above");
                    let mut backend = WgpuSurfaceReconfigureBackend {
                        gpu: &self.gpu,
                        surface,
                    };
                    drive_surface_reconfigure(
                        &mut backend,
                        latest.width,
                        latest.height,
                        self.max_texture_dim,
                        true,
                        false,
                    )?
                };
                match outcome {
                    ReconfigureStepOutcome::Skipped => return Ok(FrameStatus::Skipped),
                    ReconfigureStepOutcome::RecreateDeviceAndSurface => {
                        self.recreate_device_and_surface()?;
                        return Ok(FrameStatus::NeedsRedraw);
                    }
                    ReconfigureStepOutcome::NeedsRedraw | ReconfigureStepOutcome::Acquired(_) => {
                        return Ok(FrameStatus::NeedsRedraw);
                    }
                }
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                let (lost_now, uncaptured_now) = self.check_health_snapshot()?;
                if let Some(err) = uncaptured_now {
                    return Err(format!(
                        "GPU uncaptured error before surface recovery: {err}"
                    ));
                }
                if lost_now.is_some() {
                    self.recreate_device_and_surface()?;
                } else {
                    self.recreate_surface()?;
                }
                let (_, uncaptured_after_recreate) = self.check_health_snapshot()?;
                if let Some(err) = uncaptured_after_recreate {
                    return Err(format!(
                        "GPU uncaptured error during surface recovery: {err}"
                    ));
                }
                return Ok(FrameStatus::NeedsRedraw);
            }
            wgpu::CurrentSurfaceTexture::Timeout => {
                return Ok(FrameStatus::NeedsRedraw);
            }
            wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(FrameStatus::Occluded);
            }
            other => {
                let desc = format!("{other:?}");
                let (lost_now, uncaptured_now) = self.check_health_snapshot()?;
                match classify_surface_acquire_fallback(
                    &desc,
                    lost_now.as_deref(),
                    uncaptured_now.as_deref(),
                ) {
                    SurfaceRecoveryPlan::RecreateDeviceAndSurface => {
                        self.recreate_device_and_surface()?;
                        return Ok(FrameStatus::NeedsRedraw);
                    }
                    SurfaceRecoveryPlan::Fatal(msg) => return Err(msg),
                    _ => return Err(format!("surface acquire failed: {desc}")),
                }
            }
        };

        notify_stage(&mut observer, RenderStage::Encode);
        self.scene.reset();
        encode_display_list(&mut self.scene, text_engine, display_list, scale_factor);
        notify_stage(&mut observer, RenderStage::Submit);

        let surface = self.surface.as_ref().expect("surface present");
        let width = surface.config.width;
        let height = surface.config.height;

        self.renderer
            .render_to_texture(
                &self.gpu.device,
                &self.gpu.queue,
                &self.scene,
                &surface.target_view,
                &RenderParams {
                    base_color: background.to_peniko(),
                    width,
                    height,
                    antialiasing_method: AaConfig::Area,
                },
            )
            .map_err(|e| format!("vello render_to_texture failed: {e}"))?;

        let frame_view = surface_texture
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("weft_surface_blit"),
            });
        surface.blitter.copy(
            &self.gpu.device,
            &mut encoder,
            &surface.target_view,
            &frame_view,
        );
        self.gpu.queue.submit([encoder.finish()]);
        notify_stage(&mut observer, RenderStage::Present);
        self.window.pre_present_notify();
        self.gpu.queue.present(surface_texture);

        let (lost_after, uncaptured_after) = self.check_health_snapshot()?;
        classify_post_present_health(lost_after.as_deref(), uncaptured_after.as_deref())
    }
}

#[cfg(feature = "gpu")]
impl LostSurfaceBackend for GpuWindowRenderer {
    type RawSurface = wgpu::Surface<'static>;

    fn probe_support(&self, raw: &Self::RawSurface) -> bool {
        self.gpu.adapter.is_surface_supported(raw)
    }

    fn active_health(&self) -> Result<(Option<String>, Option<String>), String> {
        self.check_health_snapshot()
    }

    fn configure_current(
        &mut self,
        raw: Self::RawSurface,
    ) -> Result<SurfaceRecreationOutcome<()>, String> {
        let size = self.window.inner_size();
        let created = create_surface_prevalidated(
            size.width,
            size.height,
            || Ok(((), self.max_texture_dim)),
            |&(), w, h| Self::configure_active_surface_classified(&self.gpu, raw, w, h),
        )?;
        self.surface = match created {
            None => None,
            Some(((), _, SurfaceRecreationOutcome::Configured(surface))) => Some(surface),
            Some(((), _, SurfaceRecreationOutcome::RecreateDeviceAndSurface)) => {
                return Ok(SurfaceRecreationOutcome::RecreateDeviceAndSurface);
            }
        };
        Ok(SurfaceRecreationOutcome::Configured(()))
    }

    fn switch_adapter(&mut self, raw: Self::RawSurface) -> Result<(), String> {
        let size = self.window.inner_size();
        let state = run_with_suppressed_panic_hook("GPU device switch failed", || {
            Self::build_device_for_surface(
                self.display_instance.instance(),
                raw,
                size.width,
                size.height,
                &self.gpu.health,
                &self.wakeup,
            )
        })?;
        (self.gpu, self.renderer, self.max_texture_dim, self.surface) = state;
        Ok(())
    }

    fn rebuild_device_and_surface(&mut self) -> Result<(), String> {
        self.recreate_device_and_surface()
    }
}

/// Edges in logical coordinates, for culling. A NaN edge stays NaN through every step, and no
/// comparison with it culls anything.
#[cfg(feature = "gpu")]
#[derive(Debug, Clone, Copy)]
struct Bounds {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

#[cfg(feature = "gpu")]
impl Bounds {
    /// The edges of `rect` as written: a negative width or height makes them cross.
    fn of(rect: Rect) -> Self {
        let x = f64::from(rect.x);
        let y = f64::from(rect.y);
        Self {
            x0: x,
            y0: y,
            x1: x + f64::from(rect.width),
            y1: y + f64::from(rect.height),
        }
    }

    /// Order the edges, for a shape that covers the same area with a negative width or height.
    fn sorted(self) -> Self {
        let (x0, x1) = if self.x0 <= self.x1 {
            (self.x0, self.x1)
        } else {
            (self.x1, self.x0)
        };
        let (y0, y1) = if self.y0 <= self.y1 {
            (self.y0, self.y1)
        } else {
            (self.y1, self.y0)
        };
        Self { x0, y0, x1, y1 }
    }

    fn extended(self, by: f64) -> Self {
        Self {
            x0: self.x0 - by,
            y0: self.y0 - by,
            x1: self.x1 + by,
            y1: self.y1 + by,
        }
    }

    fn intersection(self, other: Self) -> Self {
        // Unlike `f64::max` and `f64::min`, these keep a NaN from either side.
        let larger = |a: f64, b: f64| if a.is_nan() || a > b { a } else { b };
        let smaller = |a: f64, b: f64| if a.is_nan() || a < b { a } else { b };
        Self {
            x0: larger(self.x0, other.x0),
            y0: larger(self.y0, other.y0),
            x1: smaller(self.x1, other.x1),
            y1: smaller(self.y1, other.y1),
        }
    }

    /// Whether nothing drawn within `self` can show inside `clip`.
    fn is_outside(self, clip: Self) -> bool {
        clip.x0 > clip.x1
            || clip.y0 > clip.y1
            || self.x1 < clip.x0
            || self.x0 > clip.x1
            || self.y1 < clip.y0
            || self.y0 > clip.y1
    }
}

/// The bounds of a clip pushed inside `outer`. `margin` is one device pixel in logical units:
/// antialiasing lets a clip and a shape that nearly touch share a pixel.
#[cfg(feature = "gpu")]
fn clip_bounds(rect: Rect, margin: f64, outer: Option<&Bounds>) -> Bounds {
    let bounds = Bounds::of(rect).extended(margin);
    outer.map_or(bounds, |outer| bounds.intersection(*outer))
}

/// What a drawing command can touch; `None` for the clip and opacity commands, which are never
/// culled by bounds.
#[cfg(feature = "gpu")]
fn command_bounds(cmd: &PaintCommand) -> Option<Bounds> {
    let bounds = match cmd {
        PaintCommand::FillRoundedRect { rect, .. }
        | PaintCommand::FillGradient { rect, .. }
        | PaintCommand::DrawTextLine { rect, .. } => Bounds::of(*rect).sorted(),
        // The largest clip the text can get; whether it fits is only known once it is shaped.
        PaintCommand::DrawText { rect, .. } => Bounds::of(*rect)
            .sorted()
            .extended(f64::from(TEXT_CLIP_MARGIN)),
        PaintCommand::StrokeRoundedRect {
            rect, stroke_width, ..
        } => Bounds::of(*rect)
            .sorted()
            .extended(f64::from(stroke_width.abs())),
        PaintCommand::FillRoundedBorder { rect, width, .. } => {
            // A negative border width puts the inner contour outside the rectangle.
            let outward = if *width >= 0.0 { 0.0 } else { -width };
            Bounds::of(*rect).sorted().extended(f64::from(outward))
        }
        PaintCommand::DrawShadow { .. } => {
            let area = effects::Shadow::of(cmd)?.area();
            Bounds {
                x0: area.x0,
                y0: area.y0,
                x1: area.x1,
                y1: area.y1,
            }
            .sorted()
        }
        PaintCommand::PushClip { .. }
        | PaintCommand::PopClip
        | PaintCommand::PushOpacity { .. }
        | PaintCommand::PopOpacity => return None,
    };
    Some(bounds)
}

#[cfg(feature = "gpu")]
fn encode_display_list(
    scene: &mut Scene,
    text_engine: &mut TextEngine,
    display_list: &DisplayList,
    scale_factor: f64,
) {
    let scale = Affine::scale(scale_factor);
    // Every clip counts as one device pixel larger on each side; see `clip_bounds`.
    let margin = 1.0 / scale_factor;
    let mut clips: Vec<Bounds> = Vec::new();
    let mut layer_plans = effects::plan_layers(display_list.commands(), scale_factor).into_iter();
    // The open opacity groups, and how many of them hide their content.
    let mut groups: Vec<effects::LayerPlan> = Vec::new();
    let mut hidden = 0_usize;

    for cmd in display_list.commands() {
        if let Some(bounds) = command_bounds(cmd) {
            if hidden > 0 || clips.last().is_some_and(|clip| bounds.is_outside(*clip)) {
                continue;
            }
        }
        match cmd {
            PaintCommand::FillRoundedRect { color, .. } if color.a == 0.0 => continue,
            PaintCommand::FillRoundedRect {
                rect,
                radius,
                color,
            } => {
                let shape = rounded_shape(*rect, *radius);
                scene.fill(Fill::NonZero, scale, color.to_peniko(), None, &shape);
            }
            PaintCommand::StrokeRoundedRect {
                rect,
                radius,
                stroke_width,
                color,
            } => {
                let shape = rounded_shape(*rect, *radius);
                scene.stroke(
                    &Stroke::new(f64::from(*stroke_width)),
                    scale,
                    color.to_peniko(),
                    None,
                    &shape,
                );
            }
            PaintCommand::FillRoundedBorder {
                rect,
                radius,
                width,
                color,
            } => {
                let tolerance = effects::path_tolerance(scale_factor);
                let mut ring = rounded_shape(*rect, *radius).to_path(tolerance);
                let inner = rect.inset(*width, *width);
                ring.extend(
                    rounded_shape(inner, (radius - width).max(0.0)).path_elements(tolerance),
                );
                scene.fill(Fill::EvenOdd, scale, color.to_peniko(), None, &ring);
            }
            PaintCommand::FillGradient {
                rect,
                radius,
                gradient,
            } => effects::encode_gradient(scene, scale, *rect, *radius, gradient),
            cmd @ PaintCommand::DrawShadow { .. } => {
                if let Some(shadow) = effects::Shadow::of(cmd) {
                    shadow.encode(scene, scale_factor);
                }
            }
            PaintCommand::PushOpacity { opacity } => {
                let plan = layer_plans.next().unwrap_or(effects::LayerPlan::Hidden);
                match plan {
                    effects::LayerPlan::Layer(rect) => scene.push_layer(
                        Fill::NonZero,
                        BlendMode::default(),
                        *opacity,
                        Affine::IDENTITY,
                        &rect,
                    ),
                    effects::LayerPlan::Hidden => hidden += 1,
                    effects::LayerPlan::Opaque => {}
                }
                groups.push(plan);
            }
            PaintCommand::PopOpacity => match groups.pop() {
                Some(effects::LayerPlan::Layer(_)) => scene.pop_layer(),
                Some(effects::LayerPlan::Hidden) => hidden -= 1,
                Some(effects::LayerPlan::Opaque) | None => {}
            },
            cmd @ PaintCommand::DrawText { .. } => {
                text_engine.encode_text(scene, cmd, scale_factor);
            }
            cmd @ PaintCommand::DrawTextLine { .. } => {
                text_engine.encode_text_line(scene, cmd, scale_factor);
            }
            PaintCommand::PushClip { rect, radius } => {
                let bounds = clip_bounds(*rect, margin, clips.last());
                clips.push(bounds);
                if rect.width <= 0.0 || rect.height <= 0.0 {
                    let empty = vello::kurbo::Rect::new(
                        f64::from(rect.x),
                        f64::from(rect.y),
                        f64::from(rect.x),
                        f64::from(rect.y),
                    );
                    scene.push_clip_layer(Fill::NonZero, scale, &empty);
                } else {
                    let shape = rounded_shape(*rect, *radius);
                    scene.push_clip_layer(Fill::NonZero, scale, &shape);
                }
            }
            PaintCommand::PopClip => {
                clips.pop();
                scene.pop_layer();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[cfg(feature = "gpu")]
    #[test]
    fn overflowing_text_is_clipped_to_its_scaled_content_rect() {
        let rect = Rect {
            x: 11.0,
            y: 13.0,
            width: 24.0,
            height: 7.0,
        };
        let mut scene = Scene::new();
        let mut engine = TextEngine::new();
        let cmd = PaintCommand::DrawText {
            rect,
            wrap_width: rect.width,
            text: Arc::from("UnbreakableWord wrapped words"),
            font_size: 16.0,
            weight: FontWeight::Regular,
            color: Color::WHITE,
            align: TextAlign::Center,
        };
        engine.encode_text(&mut scene, &cmd, 2.0);

        // Compare with the encoding of a single clip in window coordinates. No device is required.
        let mut clip = Scene::new();
        clip.push_clip_layer(
            Fill::NonZero,
            Affine::scale(2.0),
            &vello::kurbo::Rect::new(11.0, 13.0, 35.0, 20.0),
        );
        clip.pop_layer();
        let actual = scene.encoding();
        let expected = clip.encoding();
        assert!(actual.path_data.starts_with(&expected.path_data));
        assert!(actual.transforms.starts_with(&expected.transforms));
        assert!(actual.draw_tags.first() == expected.draw_tags.first());
        assert!(actual.draw_tags.last() == expected.draw_tags.last());
        assert_eq!(actual.n_open_clips, 0);

        scene.reset();
        let hidden = PaintCommand::DrawText {
            rect: Rect { width: 0.0, ..rect },
            wrap_width: 0.0,
            text: Arc::from("hidden"),
            font_size: 16.0,
            weight: FontWeight::Regular,
            color: Color::WHITE,
            align: TextAlign::Center,
        };
        engine.encode_text(&mut scene, &hidden, 2.0);
        assert!(scene.encoding().is_empty());
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn draw_text_line_clips_to_rect_centers_without_clamping_and_skips_empty_rects() {
        let rect = Rect {
            x: 11.0,
            y: 13.0,
            width: 24.0,
            height: 7.0,
        };
        let scale = 2.0_f64;
        let offset_x = 5.0_f32;
        let text = Arc::<str>::from("Single line text that overflows horizontally");
        let mut scene = Scene::new();
        let mut engine = TextEngine::new();
        let cmd = PaintCommand::DrawTextLine {
            rect,
            offset_x,
            text: Arc::clone(&text),
            font_size: 16.0,
            weight: FontWeight::Regular,
            color: Color::WHITE,
        };
        engine.encode_text_line(&mut scene, &cmd, scale);

        let mut clip = Scene::new();
        clip.push_clip_layer(
            Fill::NonZero,
            Affine::scale(scale),
            &vello::kurbo::Rect::new(11.0, 13.0, 35.0, 20.0),
        );
        clip.pop_layer();
        let actual = scene.encoding();
        let expected = clip.encoding();
        assert!(actual.path_data.starts_with(&expected.path_data));
        assert!(actual.transforms.starts_with(&expected.transforms));
        assert!(actual.draw_tags.first() == expected.draw_tags.first());
        assert!(actual.draw_tags.last() == expected.draw_tags.last());
        assert_eq!(actual.n_open_clips, 0);

        // Verify `offset_x` shifts glyphs left and vertical centering is not clamped at 0 when
        // `rect.height < layout.height()`.
        let layout = engine.line_layout(&text, 16.0, FontWeight::Regular).clone();
        assert!(
            layout.height() > rect.height,
            "test expects line taller than rect to verify unclamped vertical centering"
        );
        let expected_y_offset = (rect.height - layout.height()) * 0.5;
        assert!(expected_y_offset < 0.0);

        let mut scene_zero_offset = Scene::new();
        let cmd_zero_offset = PaintCommand::DrawTextLine {
            rect,
            offset_x: 0.0,
            text: Arc::clone(&text),
            font_size: 16.0,
            weight: FontWeight::Regular,
            color: Color::WHITE,
        };
        engine.encode_text_line(&mut scene_zero_offset, &cmd_zero_offset, scale);

        let mut scene_clamped = Scene::new();
        let cmd_clamped = PaintCommand::DrawText {
            rect,
            wrap_width: 10_000.0,
            text: Arc::clone(&text),
            font_size: 16.0,
            weight: FontWeight::Regular,
            color: Color::WHITE,
            align: TextAlign::Left,
        };
        engine.encode_text(&mut scene_clamped, &cmd_clamped, scale);

        let run_shifted = actual
            .resources
            .glyph_runs
            .first()
            .expect("encoded glyph run");
        let run_zero = scene_zero_offset
            .encoding()
            .resources
            .glyph_runs
            .first()
            .expect("encoded glyph run");
        let run_clamped = scene_clamped
            .encoding()
            .resources
            .glyph_runs
            .first()
            .expect("encoded glyph run");
        assert!(
            ((f64::from(run_zero.transform.translation[0])
                - f64::from(run_shifted.transform.translation[0]))
                - f64::from(offset_x) * scale)
                .abs()
                < 1e-3,
            "offset_x must shift glyphs left by offset_x * scale"
        );
        assert!(
            ((f64::from(run_zero.transform.translation[1])
                - f64::from(run_clamped.transform.translation[1]))
                - f64::from(expected_y_offset) * scale)
                .abs()
                < 1e-3,
            "DrawTextLine vertical centering must not clamp at 0"
        );

        // Empty width or empty height encodes nothing.
        for empty_rect in [
            Rect { width: 0.0, ..rect },
            Rect {
                height: 0.0,
                ..rect
            },
            Rect {
                width: -5.0,
                ..rect
            },
        ] {
            scene.reset();
            let hidden = PaintCommand::DrawTextLine {
                rect: empty_rect,
                offset_x: 0.0,
                text: Arc::from("hidden"),
                font_size: 16.0,
                weight: FontWeight::Regular,
                color: Color::WHITE,
            };
            engine.encode_text_line(&mut scene, &hidden, scale);
            assert!(scene.encoding().is_empty());
        }
    }

    /// A left-aligned text whose wrap width, and so whose layout, does not depend on `rect`.
    #[cfg(feature = "gpu")]
    fn unwrapped_text(rect: Rect) -> PaintCommand {
        PaintCommand::DrawText {
            rect,
            wrap_width: 10_000.0,
            text: Arc::from("jumping group"),
            font_size: 16.0,
            weight: FontWeight::Regular,
            color: Color::WHITE,
            align: TextAlign::Left,
        }
    }

    /// Checks the encoding of an [`unwrapped_text`] whose rectangle is `extra` larger than its
    /// layout: its clip is the rectangle grown by `grown` on both sides of each axis.
    #[cfg(feature = "gpu")]
    fn assert_text_clip(engine: &mut TextEngine, extra: (f32, f32), grown: (f32, f32)) {
        let layout = engine
            .layout_for_draw_text(&unwrapped_text(area(0.0, 0.0, 1.0, 1.0)))
            .expect("text layout")
            .clone();
        let rect = area(
            11.0,
            13.0,
            layout.width() + extra.0,
            layout.height() + extra.1,
        );
        let mut actual = Scene::new();
        engine.encode_text(&mut actual, &unwrapped_text(rect), 2.0);

        let clip = area(
            rect.x - grown.0,
            rect.y - grown.1,
            rect.width + 2.0 * grown.0,
            rect.height + 2.0 * grown.1,
        );
        let mut expected = Scene::new();
        encode_layout_glyphs(
            &mut expected,
            &layout,
            clip,
            rect.x,
            rect.y + (rect.height - layout.height()).max(0.0) * 0.5,
            Color::WHITE,
            2.0,
        );
        assert!(!actual.encoding().resources.glyphs.is_empty());
        assert!(
            same_encoding(&actual, &expected),
            "extra {extra:?}, grown {grown:?}"
        );
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn text_that_fits_is_clipped_one_logical_pixel_outside_its_rect() {
        let mut engine = TextEngine::new();
        assert_text_clip(&mut engine, (0.0, 0.0), (1.0, 1.0));
        assert_text_clip(&mut engine, (10.0, 6.0), (1.0, 1.0));
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn overflowing_text_is_clipped_exactly_on_the_overflowing_axis_only() {
        let mut engine = TextEngine::new();
        // Too high but not too wide, too wide but not too high, and both.
        assert_text_clip(&mut engine, (4.0, -2.0), (1.0, 0.0));
        assert_text_clip(&mut engine, (-2.0, 4.0), (0.0, 1.0));
        assert_text_clip(&mut engine, (-2.0, -2.0), (0.0, 0.0));
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn draw_text_line_that_fits_is_still_clipped_to_its_rect() {
        let mut engine = TextEngine::new();
        let rect = area(11.0, 13.0, 1_000.0, 100.0);
        let command = PaintCommand::DrawTextLine {
            rect,
            offset_x: 0.0,
            text: Arc::from("jumping group"),
            font_size: 16.0,
            weight: FontWeight::Regular,
            color: Color::WHITE,
        };
        let mut actual = Scene::new();
        engine.encode_text_line(&mut actual, &command, 2.0);

        let layout = engine
            .line_layout("jumping group", 16.0, FontWeight::Regular)
            .clone();
        assert!(layout.width() <= rect.width && layout.height() <= rect.height);
        let mut expected = Scene::new();
        encode_layout_glyphs(
            &mut expected,
            &layout,
            rect,
            rect.x - line_left_offset(&layout),
            rect.y + (rect.height - layout.height()) * 0.5,
            Color::WHITE,
            2.0,
        );
        assert!(same_encoding(&actual, &expected));
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn text_within_one_logical_pixel_of_a_clip_is_encoded() {
        let mut engine = TextEngine::new();
        let clip = area(100.0, 100.0, 100.0, 100.0);
        // Left, right, above and below, at `gap` from the clip.
        let around = |gap: f32| {
            [
                area(60.0 - gap, 120.0, 40.0, 20.0),
                area(200.0 + gap, 120.0, 40.0, 20.0),
                area(120.0, 80.0 - gap, 40.0, 20.0),
                area(120.0, 200.0 + gap, 40.0, 20.0),
            ]
        };
        for scale in [1.0, 2.0] {
            for rect in around(1.0) {
                let command = unwrapped_text(rect);
                assert!(!is_culled(&mut engine, &[clip], &command, scale));
            }
            for rect in around(2.5) {
                let command = unwrapped_text(rect);
                assert!(is_culled(&mut engine, &[clip], &command, scale));
            }
        }
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn an_opacity_layer_covers_the_pixel_around_a_text() {
        let text = unwrapped_text(area(10.0, 20.0, 30.0, 10.0));
        let commands = group(0.5, std::slice::from_ref(&text));
        for (scale, [x0, y0, x1, y1]) in [
            (1.0, [9.0, 19.0, 41.0, 31.0]),
            (2.0, [18.0, 38.0, 82.0, 62.0]),
        ] {
            assert_eq!(
                effects::plan_layers(&commands, scale),
                [effects::LayerPlan::Layer(vello::kurbo::Rect::new(
                    x0, y0, x1, y1
                ))]
            );
        }
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn text_engine_line_queries_cover_ascii_cjk_trailing_spaces_spans_and_edge_inputs() {
        let mut engine = TextEngine::new();
        let size = 16.0;
        let weight = FontWeight::Regular;

        // Trailing spaces contribute to `line_width`.
        let w_a = engine.line_width("a", size, weight);
        let w_a_space = engine.line_width("a ", size, weight);
        assert!(w_a > 0.0);
        assert!(
            w_a_space > w_a,
            "trailing space must increase line_width ({w_a_space} <= {w_a})"
        );

        // Caret x and boundary round-trip on ASCII, CJK, and trailing spaces.
        for sample in ["hello", "中文测试", "a ", "a中b "] {
            let width = engine.line_width(sample, size, weight);
            assert!(width > 0.0);
            assert_eq!(engine.line_caret_x(sample, size, weight, 0), 0.0);
            assert_eq!(
                engine.line_caret_x(sample, size, weight, sample.len()),
                width
            );
            assert_eq!(
                engine.line_caret_x(sample, size, weight, sample.len() + 50),
                width
            );

            let mut boundaries: Vec<usize> = sample.char_indices().map(|(i, _)| i).collect();
            boundaries.push(sample.len());
            let mut prev_x = 0.0_f32;
            for &byte in &boundaries {
                let x = engine.line_caret_x(sample, size, weight, byte);
                assert!(
                    x >= prev_x,
                    "caret x decreased for `{sample}` at byte {byte}: {x} < {prev_x}"
                );
                assert_eq!(
                    engine.line_boundary_at(sample, size, weight, x),
                    Some(byte),
                    "boundary round-trip failed for `{sample}` at byte {byte} (x={x})"
                );
                prev_x = x;
            }
            assert_eq!(
                engine.line_boundary_at(sample, size, weight, -10.0),
                Some(0)
            );
            assert_eq!(
                engine.line_boundary_at(sample, size, weight, width + 50.0),
                Some(sample.len())
            );
        }

        // Mid-scalar byte offset rounds down to the scalar's start.
        let cjk = "a中b";
        let x_start_cjk = engine.line_caret_x(cjk, size, weight, 1);
        let x_end_cjk = engine.line_caret_x(cjk, size, weight, 4);
        assert_eq!(engine.line_caret_x(cjk, size, weight, 2), x_start_cjk);
        assert_eq!(engine.line_caret_x(cjk, size, weight, 3), x_start_cjk);

        // Spans: CJK scalar runs from its caret x to the next one.
        let cjk_spans = engine.line_spans(cjk, size, weight, 1..4);
        assert_eq!(cjk_spans, vec![(x_start_cjk, x_end_cjk)]);
        assert!(x_end_cjk > x_start_cjk);

        // Spans: touching cluster extents merge into a single span.
        let merged_ascii = engine.line_spans("hello", size, weight, 0..5);
        assert_eq!(
            merged_ascii,
            vec![(0.0, engine.line_width("hello", size, weight))]
        );

        // Spans: a range of one combining mark between a letter and another combining mark
        // still has a nonempty span (its containing cluster's extent).
        let combining = "a\u{0300}\u{0301}";
        let mark_start = 1;
        let mark_end = 1 + '\u{0300}'.len_utf8();
        let mark_spans = engine.line_spans(combining, size, weight, mark_start..mark_end);
        assert_eq!(mark_spans.len(), 1);
        assert!(
            mark_spans[0].1 > mark_spans[0].0,
            "combining mark span must be nonempty"
        );

        // Empty, reversed, and out-of-range ranges yield no spans.
        assert!(engine.line_spans("hello", size, weight, 2..2).is_empty());
        let reversed = Range { start: 4, end: 2 };
        assert!(engine
            .line_spans("hello", size, weight, reversed)
            .is_empty());
        assert!(engine.line_spans("hello", size, weight, 50..60).is_empty());

        // Non-finite x returns None; no query panics on edge inputs.
        assert_eq!(
            engine.line_boundary_at("hello", size, weight, f32::NAN),
            None
        );
        assert_eq!(
            engine.line_boundary_at("hello", size, weight, f32::INFINITY),
            None
        );
        assert_eq!(
            engine.line_boundary_at("hello", size, weight, f32::NEG_INFINITY),
            None
        );
        assert_eq!(
            engine.line_caret_x("hello", size, weight, usize::MAX),
            engine.line_width("hello", size, weight)
        );
        assert_eq!(engine.line_width("", size, weight), 0.0);
        assert_eq!(engine.line_caret_x("", size, weight, 0), 0.0);
        assert_eq!(engine.line_caret_x("", size, weight, 5), 0.0);
        assert_eq!(engine.line_boundary_at("", size, weight, 0.0), Some(0));
        assert!(engine.line_spans("", size, weight, 0..1).is_empty());
        assert_eq!(engine.line_width("hello", f32::NAN, weight), 0.0);
        assert_eq!(engine.line_caret_x("hello", 0.0, weight, 2), 0.0);
        assert_eq!(engine.line_boundary_at("hello", -1.0, weight, 5.0), None);
        assert!(engine
            .line_spans("hello", f32::NAN, weight, 0..2)
            .is_empty());

        // RTL with trailing space stays non-negative and within [0, line_width].
        let rtl = "שלום ";
        let rtl_w = engine.line_width(rtl, size, weight);
        assert!(rtl_w > 0.0);
        let rtl_start = engine.line_caret_x(rtl, size, weight, 0);
        let rtl_end = engine.line_caret_x(rtl, size, weight, rtl.len());
        assert!(rtl_start >= 0.0 && rtl_start <= rtl_w + 1e-3);
        assert!(rtl_end >= 0.0 && rtl_end <= rtl_w + 1e-3);
        let rtl_spans = engine.line_spans(rtl, size, weight, 0..rtl.len());
        assert!(!rtl_spans.is_empty());
        for (lo, hi) in rtl_spans {
            assert!(lo >= 0.0 && hi > lo);
        }
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn text_engine_measure_zero_width_returns_min_content_and_one_word_per_line() {
        let mut engine = TextEngine::new();
        let zero = engine.measure("a bb cccccccc", 16.0, FontWeight::Regular, Some(0.0));
        let longest = engine.measure("cccccccc", 16.0, FontWeight::Regular, None);
        assert_eq!(zero.width, longest.width);

        let zero_layout = engine.build_layout(
            "a bb cccccccc",
            16.0,
            FontWeight::Regular,
            Some(0.0),
            TextAlign::Left,
        );
        let single_layout =
            engine.build_layout("cccccccc", 16.0, FontWeight::Regular, None, TextAlign::Left);
        assert_eq!(zero_layout.len(), 3);
        let expected_height = (single_layout.height() * 3.0).ceil().max(16.0 * 1.25);
        assert_eq!(zero.height, expected_height);
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn text_engine_measure_at_or_above_natural_width_matches_natural_size() {
        let mut engine = TextEngine::new();
        let text = "a bb cccccccc";
        let natural = engine.measure(text, 16.0, FontWeight::Regular, None);
        assert_eq!(
            engine.measure(text, 16.0, FontWeight::Regular, Some(natural.width)),
            natural
        );
        assert_eq!(
            engine.measure(text, 16.0, FontWeight::Regular, Some(natural.width + 100.0)),
            natural
        );
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn draw_text_paint_layout_breaks_at_unrounded_wrap_width_not_rounded_rect() {
        let mut engine = TextEngine::new();
        let candidates = [
            ("Hello World", 16.0_f32),
            ("Alpha Beta", 16.0_f32),
            ("Quick Fox", 16.0_f32),
            ("Weft Layout", 16.0_f32),
            ("Flex Sizing", 16.0_f32),
            ("Alpha Beta", 16.25_f32),
            ("Hello World", 16.5_f32),
        ];
        let delta = 0.05_f32;
        let (text, font_size, w_below, w_above, rect_width) = candidates
            .into_iter()
            .find_map(|(candidate, size)| {
                let single = engine.build_layout(
                    candidate,
                    size,
                    FontWeight::Regular,
                    None,
                    TextAlign::Left,
                );
                let threshold = single.width();
                let below = threshold - delta;
                let above = threshold + delta;
                let rounded = threshold.round();
                if below > 0.0 && below.round() == rounded && above.round() == rounded {
                    Some((candidate, size, below, above, rounded))
                } else {
                    None
                }
            })
            .expect("candidate two-word label whose threshold brackets one rounded width");

        assert_eq!(w_below.round(), rect_width);
        assert_eq!(w_above.round(), rect_width);

        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: rect_width,
            height: 100.0,
        };
        let cmd_below = PaintCommand::DrawText {
            rect,
            wrap_width: w_below,
            text: Arc::from(text),
            font_size,
            weight: FontWeight::Regular,
            color: Color::WHITE,
            align: TextAlign::Center,
        };
        let cmd_above = PaintCommand::DrawText {
            rect,
            wrap_width: w_above,
            text: Arc::from(text),
            font_size,
            weight: FontWeight::Regular,
            color: Color::WHITE,
            align: TextAlign::Center,
        };

        let paint_below = engine
            .layout_for_draw_text(&cmd_below)
            .expect("DrawText layout below threshold")
            .clone();
        let paint_above = engine
            .layout_for_draw_text(&cmd_above)
            .expect("DrawText layout above threshold");
        assert_eq!(paint_below.len(), 2);
        assert_eq!(paint_above.len(), 1);

        let two_line_height = paint_below.height().ceil().max(font_size * 1.25);
        let one_line_height = paint_above.height().ceil().max(font_size * 1.25);
        assert!(two_line_height > one_line_height);
        assert_eq!(
            engine
                .measure(text, font_size, FontWeight::Regular, Some(w_below))
                .height,
            two_line_height
        );
        assert_eq!(
            engine
                .measure(text, font_size, FontWeight::Regular, Some(w_above))
                .height,
            one_line_height
        );
    }

    #[test]
    fn rounded_box_records_srgba_fill_and_inner_border_geometry() {
        let rect = Rect {
            x: 10.0,
            y: 20.0,
            width: 30.0,
            height: 20.0,
        };
        let color = Color::from_rgba8([128, 255, 0, 64]);
        assert_eq!(color, Color::rgba(128.0 / 255.0, 1.0, 0.0, 64.0 / 255.0));
        let mut dl = DisplayList::new();
        dl.paint_box(rect, 30.0, Some(color.into()), Some((4.0, Color::WHITE)));
        assert_eq!(
            dl.commands(),
            &[
                PaintCommand::FillRoundedRect {
                    rect,
                    radius: 10.0,
                    color
                },
                PaintCommand::StrokeRoundedRect {
                    rect: rect.inset(2.0, 2.0),
                    radius: 8.0,
                    stroke_width: 4.0,
                    color: Color::WHITE
                },
            ]
        );
        dl.clear();
        dl.paint_box(rect, 2.0, None, Some((0.0, color)));
        assert!(dl.commands().is_empty());
        dl.paint_box(rect, 1.0, None, Some((4.0, color)));
        assert_eq!(
            dl.commands(),
            &[PaintCommand::FillRoundedBorder {
                rect,
                radius: 1.0,
                width: 4.0,
                color
            }]
        );
        dl.clear();
        dl.paint_box(rect, 2.0, None, Some((64.0, color)));
        assert_eq!(
            dl.commands(),
            &[PaintCommand::FillRoundedRect {
                rect,
                radius: 2.0,
                color
            }]
        );
    }

    #[test]
    fn records_and_clears_display_list_commands() {
        let mut dl = DisplayList::new();
        dl.push(PaintCommand::FillRoundedRect {
            rect: Rect {
                x: 10.0,
                y: 20.0,
                width: 100.0,
                height: 40.0,
            },
            radius: 8.0,
            color: Color::from_rgb8(14, 165, 233),
        });
        dl.push(PaintCommand::DrawText {
            rect: Rect {
                x: 10.0,
                y: 20.0,
                width: 100.0,
                height: 40.0,
            },
            wrap_width: 100.0,
            text: Arc::from("Weft"),
            font_size: 16.0,
            weight: FontWeight::Bold,
            color: Color::WHITE,
            align: TextAlign::Center,
        });

        assert_eq!(dl.commands().len(), 2);
        dl.clear();
        assert!(dl.commands().is_empty());
    }

    #[test]
    fn records_push_clip_and_pop_clip_commands() {
        let clip_rect = Rect {
            x: 10.0,
            y: 20.0,
            width: 120.0,
            height: 80.0,
        };
        let mut dl = DisplayList::new();
        dl.push(PaintCommand::PushClip {
            rect: clip_rect,
            radius: 12.0,
        });
        dl.push(PaintCommand::PopClip);
        assert_eq!(
            dl.commands(),
            &[
                PaintCommand::PushClip {
                    rect: clip_rect,
                    radius: 12.0,
                },
                PaintCommand::PopClip,
            ]
        );
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn push_clip_and_pop_clip_encode_scaled_rounded_layers_and_stay_balanced() {
        let outer = Rect {
            x: 10.0,
            y: 12.0,
            width: 100.0,
            height: 80.0,
        };
        let inner = Rect {
            x: 18.0,
            y: 20.0,
            width: 50.0,
            height: 40.0,
        };
        let child = Rect {
            x: 20.0,
            y: 24.0,
            width: 30.0,
            height: 16.0,
        };
        let scale = 2.0_f64;

        let mut dl = DisplayList::new();
        dl.push(PaintCommand::PushClip {
            rect: outer,
            radius: 10.0,
        });
        dl.push(PaintCommand::PushClip {
            rect: inner,
            radius: 6.0,
        });
        dl.push(PaintCommand::FillRoundedRect {
            rect: child,
            radius: 0.0,
            color: Color::WHITE,
        });
        dl.push(PaintCommand::PopClip);
        dl.push(PaintCommand::PopClip);

        let mut actual_scene = Scene::new();
        let mut text_engine = TextEngine::new();
        encode_display_list(&mut actual_scene, &mut text_engine, &dl, scale);

        let mut expected_scene = Scene::new();
        let affine = Affine::scale(scale);
        expected_scene.push_clip_layer(Fill::NonZero, affine, &rounded_shape(outer, 10.0));
        expected_scene.push_clip_layer(Fill::NonZero, affine, &rounded_shape(inner, 6.0));
        expected_scene.fill(
            Fill::NonZero,
            affine,
            Color::WHITE.to_peniko(),
            None,
            &rounded_shape(child, 0.0),
        );
        expected_scene.pop_layer();
        expected_scene.pop_layer();

        let actual = actual_scene.encoding();
        let expected = expected_scene.encoding();
        assert_eq!(actual.path_data, expected.path_data);
        assert_eq!(actual.transforms, expected.transforms);
        assert!(actual.draw_tags == expected.draw_tags);
        assert_eq!(actual.n_open_clips, 0);

        // Zero-area clip still pushes and pops a balanced layer.
        let mut empty_dl = DisplayList::new();
        empty_dl.push(PaintCommand::PushClip {
            rect: Rect {
                x: 5.0,
                y: 6.0,
                width: 0.0,
                height: 20.0,
            },
            radius: 8.0,
        });
        empty_dl.push(PaintCommand::FillRoundedRect {
            rect: child,
            radius: 0.0,
            color: Color::WHITE,
        });
        empty_dl.push(PaintCommand::PopClip);

        let mut empty_scene = Scene::new();
        encode_display_list(&mut empty_scene, &mut text_engine, &empty_dl, scale);
        assert_eq!(empty_scene.encoding().n_open_clips, 0);
        // The fill lies outside the empty clip and is culled: the layer alone remains.
        assert_eq!(empty_scene.encoding().draw_tags.len(), 2);
    }

    #[cfg(feature = "gpu")]
    fn area(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// One command of every drawing kind, each drawn within `rect`.
    #[cfg(feature = "gpu")]
    fn drawing_commands(rect: Rect) -> Vec<PaintCommand> {
        vec![
            PaintCommand::FillRoundedRect {
                rect,
                radius: 2.0,
                color: Color::WHITE,
            },
            PaintCommand::StrokeRoundedRect {
                rect,
                radius: 2.0,
                stroke_width: 1.0,
                color: Color::WHITE,
            },
            PaintCommand::FillRoundedBorder {
                rect,
                radius: 0.0,
                width: 1.0,
                color: Color::WHITE,
            },
            PaintCommand::DrawText {
                rect,
                wrap_width: rect.width,
                text: Arc::from("text"),
                font_size: 12.0,
                weight: FontWeight::Regular,
                color: Color::WHITE,
                align: TextAlign::Left,
            },
            PaintCommand::DrawTextLine {
                rect,
                offset_x: 0.0,
                text: Arc::from("line"),
                font_size: 12.0,
                weight: FontWeight::Regular,
                color: Color::WHITE,
            },
            PaintCommand::FillGradient {
                rect,
                radius: 2.0,
                gradient: gradient(GradientKind::Radial, &[Color::WHITE, Color::BLACK]),
            },
            // Without blur and offset it paints exactly `rect`.
            shadow(rect, 0.0, 0.0, 0.0, true),
        ]
    }

    #[cfg(feature = "gpu")]
    fn encoded(engine: &mut TextEngine, commands: &[PaintCommand], scale: f64) -> Scene {
        let mut list = DisplayList::new();
        for command in commands {
            list.push(command.clone());
        }
        let mut scene = Scene::new();
        encode_display_list(&mut scene, engine, &list, scale);
        scene
    }

    #[cfg(feature = "gpu")]
    fn same_encoding(a: &Scene, b: &Scene) -> bool {
        let (a, b) = (a.encoding(), b.encoding());
        a.path_tags == b.path_tags
            && a.path_data == b.path_data
            && a.draw_tags == b.draw_tags
            && a.draw_data == b.draw_data
            && a.transforms == b.transforms
            && a.styles == b.styles
            && a.resources.glyphs.len() == b.resources.glyphs.len()
            && a.resources.glyph_runs.len() == b.resources.glyph_runs.len()
    }

    #[cfg(feature = "gpu")]
    fn clipped(clips: &[Rect], inside: &[PaintCommand]) -> Vec<PaintCommand> {
        let mut commands: Vec<PaintCommand> = clips
            .iter()
            .map(|&rect| PaintCommand::PushClip { rect, radius: 0.0 })
            .collect();
        commands.extend_from_slice(inside);
        commands.extend(clips.iter().map(|_| PaintCommand::PopClip));
        commands
    }

    /// Whether `command` inside `clips` leaves no trace in the scene.
    #[cfg(feature = "gpu")]
    fn is_culled(
        engine: &mut TextEngine,
        clips: &[Rect],
        command: &PaintCommand,
        scale: f64,
    ) -> bool {
        let with = encoded(
            engine,
            &clipped(clips, std::slice::from_ref(command)),
            scale,
        );
        let without = encoded(engine, &clipped(clips, &[]), scale);
        same_encoding(&with, &without)
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn commands_far_outside_a_clip_are_not_encoded_or_shaped() {
        let mut engine = TextEngine::new();
        let clip = area(0.0, 0.0, 100.0, 100.0);
        for outside in [
            area(500.0, 10.0, 40.0, 20.0),
            area(-500.0, 10.0, 40.0, 20.0),
            area(10.0, 500.0, 40.0, 20.0),
            area(10.0, -500.0, 40.0, 20.0),
        ] {
            for command in drawing_commands(outside) {
                assert!(is_culled(&mut engine, &[clip], &command, 1.0));
            }
        }
        assert_eq!(engine.builds, 0);

        for command in drawing_commands(area(10.0, 10.0, 40.0, 20.0)) {
            assert!(!is_culled(&mut engine, &[clip], &command, 1.0));
        }
        // Without a clip nothing is culled.
        for command in drawing_commands(area(500.0, 500.0, 40.0, 20.0)) {
            assert!(!is_culled(&mut engine, &[], &command, 1.0));
        }
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn commands_within_one_device_pixel_of_a_clip_are_encoded() {
        let mut engine = TextEngine::new();
        let clip = area(100.0, 100.0, 100.0, 100.0);
        for scale in [1.0_f64, 1.25, 2.0] {
            let pixel = (1.0 / scale) as f32;
            // Left, right, above and below, at `gap` from the clip.
            let around = |gap: f32| {
                [
                    area(60.0 - gap, 120.0, 40.0, 20.0),
                    area(200.0 + gap, 120.0, 40.0, 20.0),
                    area(120.0, 80.0 - gap, 40.0, 20.0),
                    area(120.0, 200.0 + gap, 40.0, 20.0),
                ]
            };
            for gap in [0.0, pixel * 0.5] {
                for rect in around(gap) {
                    for command in drawing_commands(rect) {
                        assert!(!is_culled(&mut engine, &[clip], &command, scale));
                    }
                }
            }
            for side in 0..4 {
                for (kind, command) in drawing_commands(around(pixel + 0.5)[side])
                    .into_iter()
                    .enumerate()
                {
                    // A stroke also reaches out by its width, 1.0 here, and a `DrawText` by
                    // `TEXT_CLIP_MARGIN`, also 1.0.
                    let command = match command {
                        PaintCommand::StrokeRoundedRect { .. } | PaintCommand::DrawText { .. } => {
                            drawing_commands(around(pixel + 1.5)[side]).swap_remove(kind)
                        }
                        other => other,
                    };
                    assert!(is_culled(&mut engine, &[clip], &command, scale));
                }
            }
        }
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn nested_disjoint_and_empty_clips_cull_by_their_intersection() {
        let mut engine = TextEngine::new();
        let outer = area(0.0, 0.0, 100.0, 100.0);
        let inner = area(50.0, 0.0, 100.0, 100.0);
        for command in drawing_commands(area(10.0, 10.0, 20.0, 20.0)) {
            assert!(!is_culled(&mut engine, &[outer], &command, 1.0));
            assert!(is_culled(&mut engine, &[outer, inner], &command, 1.0));
        }
        for command in drawing_commands(area(60.0, 10.0, 20.0, 20.0)) {
            assert!(!is_culled(&mut engine, &[outer, inner], &command, 1.0));
        }

        let disjoint = area(400.0, 0.0, 100.0, 100.0);
        for rect in [
            area(10.0, 10.0, 20.0, 20.0),
            area(410.0, 10.0, 20.0, 20.0),
            area(0.0, 0.0, 600.0, 100.0),
        ] {
            for command in drawing_commands(rect) {
                assert!(is_culled(&mut engine, &[outer, disjoint], &command, 1.0));
                assert!(is_culled(
                    &mut engine,
                    &[outer, disjoint, outer],
                    &command,
                    1.0
                ));
            }
        }

        // An empty clip culls what is away from it, and a negative one culls everything.
        let empty = area(10.0, 10.0, 0.0, 0.0);
        let negative = area(50.0, 50.0, -20.0, 20.0);
        for command in drawing_commands(area(60.0, 60.0, 20.0, 20.0)) {
            assert!(is_culled(&mut engine, &[empty], &command, 1.0));
        }
        for command in drawing_commands(area(0.0, 0.0, 100.0, 100.0)) {
            assert!(is_culled(&mut engine, &[negative], &command, 1.0));
        }
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn strokes_count_their_width_and_nan_is_never_culled() {
        let mut engine = TextEngine::new();
        let clip = area(0.0, 0.0, 100.0, 100.0);
        let stroke = |stroke_width| PaintCommand::StrokeRoundedRect {
            rect: area(110.0, 10.0, 20.0, 20.0),
            radius: 0.0,
            stroke_width,
            color: Color::WHITE,
        };
        assert!(is_culled(&mut engine, &[clip], &stroke(2.0), 1.0));
        assert!(!is_culled(&mut engine, &[clip], &stroke(30.0), 1.0));

        // A negative width reaches back into the clip.
        let backwards = PaintCommand::FillRoundedRect {
            rect: area(150.0, 10.0, -100.0, 20.0),
            radius: 0.0,
            color: Color::WHITE,
        };
        assert!(!is_culled(&mut engine, &[clip], &backwards, 1.0));

        let fill = |rect| PaintCommand::FillRoundedRect {
            rect,
            radius: 0.0,
            color: Color::WHITE,
        };
        let bounds = |command: &PaintCommand| command_bounds(command).expect("drawing command");
        let clip_bounds = Bounds::of(clip);
        for rect in [
            area(f32::NAN, 10.0, 20.0, 20.0),
            area(10.0, f32::NAN, 20.0, 20.0),
        ] {
            assert!(!bounds(&fill(rect)).is_outside(clip_bounds));
        }
        assert!(!bounds(&stroke(f32::NAN)).is_outside(clip_bounds));
        // A NaN clip edge culls nothing along its axis, also through a further clip.
        let nan_clip = Bounds::of(area(f32::NAN, 0.0, 100.0, 100.0));
        let far = bounds(&fill(area(900.0, 10.0, 20.0, 20.0)));
        assert!(!far.is_outside(nan_clip));
        assert!(!far.is_outside(nan_clip.intersection(clip_bounds)));
        assert!(!far.is_outside(clip_bounds.intersection(nan_clip)));
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn commands_after_a_popped_clip_are_encoded_again() {
        let mut engine = TextEngine::new();
        let clip = area(0.0, 0.0, 50.0, 50.0);
        for command in drawing_commands(area(200.0, 200.0, 40.0, 20.0)) {
            let mut list = clipped(&[clip], std::slice::from_ref(&command));
            list.push(command.clone());
            let mut expected = clipped(&[clip], &[]);
            expected.push(command.clone());

            let actual = encoded(&mut engine, &list, 1.0);
            assert!(same_encoding(
                &actual,
                &encoded(&mut engine, &expected, 1.0)
            ));
            assert!(!same_encoding(
                &actual,
                &encoded(&mut engine, &clipped(&[clip], &[]), 1.0)
            ));
        }
    }

    fn gradient(kind: GradientKind, colors: &[Color]) -> Gradient {
        Gradient {
            kind,
            colors: Arc::from(colors),
        }
    }

    #[test]
    fn paint_box_takes_a_color_or_a_gradient_under_the_border() {
        let rect = Rect {
            x: 1.0,
            y: 2.0,
            width: 40.0,
            height: 20.0,
        };
        let border = Some((2.0, Color::BLACK));
        let mut list = DisplayList::new();
        assert!(list.is_empty());
        list.paint_box(rect, 30.0, Some(BoxFill::from(Color::WHITE)), border);
        let border_command = list.commands()[1].clone();
        assert_eq!(
            list.commands()[0],
            PaintCommand::FillRoundedRect {
                rect,
                radius: 10.0,
                color: Color::WHITE,
            }
        );
        assert_eq!(list.len(), 2);

        let fill = gradient(GradientKind::Radial, &[Color::WHITE, Color::BLACK]);
        let mut list = DisplayList::new();
        list.paint_box(rect, 30.0, Some(BoxFill::Gradient(fill.clone())), border);
        assert_eq!(
            list.commands(),
            &[
                PaintCommand::FillGradient {
                    rect,
                    radius: 10.0,
                    gradient: fill,
                },
                border_command,
            ]
        );
        list.truncate(5);
        assert_eq!(list.len(), 2);
        list.truncate(1);
        assert_eq!(list.len(), 1);
        list.truncate(0);
        assert!(list.is_empty());
    }

    #[cfg(feature = "gpu")]
    fn shadow(rect: Rect, offset: f32, blur: f32, radius: f32, under_box: bool) -> PaintCommand {
        PaintCommand::DrawShadow {
            rect,
            radius,
            offset_x: offset,
            offset_y: offset,
            blur,
            color: Color::BLACK,
            under_box,
        }
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn linear_gradient_lines_follow_css_angles_and_reach_the_corners() {
        use vello::kurbo::Point;
        for rect in [
            area(10.0, 20.0, 100.0, 100.0),
            area(10.0, 20.0, 200.0, 50.0),
            area(10.0, 20.0, 40.0, 160.0),
        ] {
            let (x, y) = (f64::from(rect.x), f64::from(rect.y));
            let (w, h) = (f64::from(rect.width), f64::from(rect.height));
            let (cx, cy) = (x + w * 0.5, y + h * 0.5);
            for (angle, start, end) in [
                (0.0, (cx, y + h), (cx, y)),
                (90.0, (x, cy), (x + w, cy)),
                (180.0, (cx, y), (cx, y + h)),
                (-90.0, (x + w, cy), (x, cy)),
                (360.0, (cx, y + h), (cx, y)),
            ] {
                let line = effects::linear_gradient_line(rect, angle);
                assert!(line.0.distance(Point::from(start)) < 1e-6, "start {angle}");
                assert!(line.1.distance(Point::from(end)) < 1e-6, "end {angle}");
            }
            for angle in [0.0, 45.0, 90.0, 180.0, -90.0, 360.0] {
                let (start, end) = effects::linear_gradient_line(rect, angle);
                let line = end - start;
                // Where the corners fall on the line: 0 is the first color, 1 the last.
                let offsets = [(x, y), (x + w, y), (x, y + h), (x + w, y + h)]
                    .map(|corner| (Point::from(corner) - start).dot(line) / line.hypot2());
                let lowest = offsets.iter().copied().fold(f64::INFINITY, f64::min);
                let highest = offsets.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                assert!(lowest.abs() < 1e-6, "first color at {angle}: {lowest}");
                assert!((highest - 1.0).abs() < 1e-6, "last color at {angle}");
            }
        }
        // 45 degrees on a square runs from the bottom left to the top right corner.
        let (start, end) = effects::linear_gradient_line(area(0.0, 0.0, 100.0, 100.0), 45.0);
        assert!(start.distance(Point::new(0.0, 100.0)) < 1e-6);
        assert!(end.distance(Point::new(100.0, 0.0)) < 1e-6);
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn radial_gradients_reach_the_corners_and_colors_are_evenly_spaced() {
        use vello::kurbo::Point;
        for rect in [
            area(10.0, 20.0, 100.0, 100.0),
            area(10.0, 20.0, 200.0, 50.0),
            area(10.0, 20.0, 40.0, 160.0),
        ] {
            let transform = effects::radial_gradient_transform(rect);
            let (x, y) = (f64::from(rect.x), f64::from(rect.y));
            let (w, h) = (f64::from(rect.width), f64::from(rect.height));
            let center = transform * Point::ORIGIN;
            assert!(center.distance(Point::new(x + w * 0.5, y + h * 0.5)) < 1e-6);
            for corner in [(x, y), (x + w, y), (x, y + h), (x + w, y + h)] {
                let in_brush = transform.inverse() * Point::from(corner);
                assert!((in_brush.distance(Point::ORIGIN) - 1.0).abs() < 1e-6);
            }
        }
        for (count, expected) in [
            (2, vec![0.0, 1.0]),
            (3, vec![0.0, 0.5, 1.0]),
            (8, (0..8).map(|i| i as f32 / 7.0).collect()),
        ] {
            let offsets: Vec<f32> = effects::color_stops(&vec![Color::WHITE; count])
                .iter()
                .map(|stop| stop.offset)
                .collect();
            assert_eq!(offsets, expected);
        }
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn gradients_encode_their_line_or_ellipse_and_nothing_when_empty() {
        use vello::peniko::Gradient as PenikoGradient;
        let mut engine = TextEngine::new();
        let rect = area(10.0, 20.0, 80.0, 40.0);
        let colors = [Color::WHITE, Color::BLACK];
        let fill = |rect, gradient| PaintCommand::FillGradient {
            rect,
            radius: 6.0,
            gradient,
        };

        for kind in [GradientKind::Linear { angle: 90.0 }, GradientKind::Radial] {
            let actual = encoded(&mut engine, &[fill(rect, gradient(kind, &colors))], 2.0);
            let (brush, transform) = match kind {
                GradientKind::Linear { .. } => {
                    (PenikoGradient::new_linear((10.0, 40.0), (90.0, 40.0)), None)
                }
                GradientKind::Radial => (
                    PenikoGradient::new_radial((0.0, 0.0), 1.0),
                    Some(effects::radial_gradient_transform(rect)),
                ),
            };
            let brush = brush.with_stops(effects::color_stops(&colors).as_slice());
            let mut expected = Scene::new();
            expected.fill(
                Fill::NonZero,
                Affine::scale(2.0),
                &brush,
                transform,
                &rounded_shape(rect, 6.0),
            );
            assert!(same_encoding(&actual, &expected));
            assert_eq!(actual.encoding().resources.color_stops.len(), 2);
        }

        let radial = |colors: &[Color]| gradient(GradientKind::Radial, colors);
        let clear = Color::rgba(1.0, 0.0, 0.0, 0.0);
        for command in [
            fill(Rect { width: 0.0, ..rect }, radial(&colors)),
            fill(
                Rect {
                    height: 0.0,
                    ..rect
                },
                radial(&colors),
            ),
            fill(
                Rect {
                    width: -5.0,
                    ..rect
                },
                radial(&colors),
            ),
            fill(rect, radial(&[])),
            fill(rect, radial(&[clear])),
            fill(rect, radial(&[clear, clear])),
            fill(
                rect,
                gradient(GradientKind::Linear { angle: f32::NAN }, &colors),
            ),
        ] {
            let scene = encoded(&mut engine, &[command], 1.0);
            assert!(scene.encoding().is_empty());
        }

        let one = encoded(&mut engine, &[fill(rect, radial(&[Color::WHITE]))], 1.25);
        let plain = encoded(
            &mut engine,
            &[PaintCommand::FillRoundedRect {
                rect,
                radius: 6.0,
                color: Color::WHITE,
            }],
            1.25,
        );
        assert!(same_encoding(&one, &plain));
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn shadow_bounds_cover_offset_and_blur_for_culling() {
        let mut engine = TextEngine::new();
        let clip = area(0.0, 0.0, 100.0, 100.0);
        // Blur 8 reaches 12 beyond the moved box.
        let bounds = command_bounds(&shadow(
            area(200.0, 300.0, 20.0, 30.0),
            5.0,
            8.0,
            0.0,
            false,
        ))
        .expect("shadow bounds");
        assert_eq!(
            [bounds.x0, bounds.y0, bounds.x1, bounds.y1],
            [193.0, 293.0, 237.0, 347.0]
        );
        for scale in [1.0_f64, 1.25, 2.0] {
            let pixel = (1.0 / scale) as f32;
            for offset in [-7.0_f32, 0.0, 7.0] {
                // The place of the box whose painted area starts `gap` right of or below the
                // clip, or ends `gap` left of or above it.
                let around = |gap: f32| {
                    let after = 100.0 + gap + 12.0 - offset;
                    let before = -gap - 12.0 - offset - 20.0;
                    let inside = 40.0 - offset;
                    [
                        area(after, inside, 20.0, 20.0),
                        area(before, inside, 20.0, 20.0),
                        area(inside, after, 20.0, 20.0),
                        area(inside, before, 20.0, 20.0),
                    ]
                };
                // Touching the clip, within its margin of one device pixel, and beyond it.
                for gap in [0.0, pixel * 0.5] {
                    for rect in around(gap) {
                        let command = shadow(rect, offset, 8.0, 0.0, false);
                        assert!(!is_culled(&mut engine, &[clip], &command, scale));
                    }
                }
                for rect in around(pixel + 0.5) {
                    let command = shadow(rect, offset, 8.0, 0.0, false);
                    assert!(is_culled(&mut engine, &[clip], &command, scale));
                }
            }
        }
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn shadows_encode_a_blur_or_a_fill_and_cut_out_their_box() {
        use vello::kurbo::{Point, Shape, Vec2};
        let mut engine = TextEngine::new();
        let rect = area(20.0, 30.0, 60.0, 40.0);
        let scale = 1.25_f64;
        let affine = Affine::scale(scale);
        let black = Color::BLACK.to_peniko();
        let border_box = kurbo_rect(rect);
        let moved = border_box + Vec2::new(4.0, 4.0);
        let tolerance = effects::path_tolerance(scale);

        // Blur 0 is a plain fill of the moved shape.
        let hard = encoded(&mut engine, &[shadow(rect, 4.0, 0.0, 8.0, true)], scale);
        let mut plain = Scene::new();
        plain.fill(
            Fill::NonZero,
            affine,
            black,
            None,
            &moved.to_rounded_rect(8.0),
        );
        assert!(same_encoding(&hard, &plain));

        let cut = encoded(&mut engine, &[shadow(rect, 4.0, 0.0, 8.0, false)], scale);
        let mut expected = Scene::new();
        expected.push_clip_layer(
            Fill::NonZero,
            affine,
            // One device pixel beyond the shape, so that only the shape's own edge is antialiased.
            &effects::cutout_path(moved.inflate(0.8, 0.8), border_box, 8.0, tolerance),
        );
        expected.fill(
            Fill::NonZero,
            affine,
            black,
            None,
            &moved.to_rounded_rect(8.0),
        );
        expected.pop_layer();
        assert!(same_encoding(&cut, &expected));
        assert_eq!(cut.encoding().n_open_clips, 0);

        // The blurred rectangle moves half a device pixel up and left; its area does not. Vello's
        // parameter is the standard deviation times the square root of 2.
        let area_painted = moved.inflate(12.0, 12.0);
        let parameter = 4.0 * std::f64::consts::SQRT_2;
        let shifted = moved - Vec2::new(0.4, 0.4);
        let under = encoded(&mut engine, &[shadow(rect, 4.0, 8.0, 8.0, true)], scale);
        let mut expected = Scene::new();
        expected.draw_blurred_rounded_rect_in(
            &area_painted,
            affine,
            shifted,
            black,
            8.0,
            parameter,
            false,
        );
        assert!(same_encoding(&under, &expected));
        let around = encoded(&mut engine, &[shadow(rect, 4.0, 8.0, 8.0, false)], scale);
        let mut expected = Scene::new();
        expected.draw_blurred_rounded_rect_in(
            &effects::cutout_path(area_painted, border_box, 8.0, tolerance),
            affine,
            shifted,
            black,
            8.0,
            parameter,
            false,
        );
        assert!(same_encoding(&around, &expected));
        assert!(!same_encoding(&around, &under));

        for under_box in [true, false] {
            for blur in [0.0, 8.0] {
                let huge = encoded(
                    &mut engine,
                    &[shadow(rect, 4.0, blur, 9999.0, under_box)],
                    scale,
                );
                let clamped = encoded(
                    &mut engine,
                    &[shadow(rect, 4.0, blur, 20.0, under_box)],
                    scale,
                );
                assert!(same_encoding(&huge, &clamped));
            }
        }

        // A box that sticks out of the shadow's area is cut, not filled.
        let far = border_box + Vec2::new(45.0, 0.0);
        let path = effects::cutout_path(far, border_box, 8.0, 0.01);
        assert_eq!(path.winding(Point::new(25.0, 50.0)), 0);
        assert_eq!(path.winding(Point::new(75.0, 50.0)), 0);
        assert_ne!(path.winding(Point::new(95.0, 50.0)), 0);
        let outer = path.bounding_box();
        assert_eq!(outer.union(border_box), outer);
        assert_eq!(outer.union(far), outer);
        // The corner outside the rounded box keeps its shadow.
        assert_ne!(path.winding(Point::new(20.5, 30.5)), 0);

        let clear = PaintCommand::DrawShadow {
            rect,
            radius: 0.0,
            offset_x: 4.0,
            offset_y: 4.0,
            blur: 8.0,
            color: Color::rgba(0.0, 0.0, 0.0, 0.0),
            under_box: false,
        };
        for command in [
            clear,
            shadow(Rect { width: 0.0, ..rect }, 4.0, 8.0, 0.0, false),
            shadow(
                Rect {
                    height: -1.0,
                    ..rect
                },
                4.0,
                8.0,
                0.0,
                true,
            ),
        ] {
            let scene = encoded(&mut engine, &[command], scale);
            assert!(scene.encoding().is_empty());
        }
    }

    #[cfg(feature = "gpu")]
    fn white(rect: Rect) -> PaintCommand {
        PaintCommand::FillRoundedRect {
            rect,
            radius: 0.0,
            color: Color::WHITE,
        }
    }

    #[cfg(feature = "gpu")]
    fn group(opacity: f32, inside: &[PaintCommand]) -> Vec<PaintCommand> {
        let mut commands = vec![PaintCommand::PushOpacity { opacity }];
        commands.extend_from_slice(inside);
        commands.push(PaintCommand::PopOpacity);
        commands
    }

    #[cfg(feature = "gpu")]
    fn push_expected(scene: &mut Scene, opacity: f32, device: [f64; 4]) {
        let [x0, y0, x1, y1] = device;
        scene.push_layer(
            Fill::NonZero,
            BlendMode::default(),
            opacity,
            Affine::IDENTITY,
            &vello::kurbo::Rect::new(x0, y0, x1, y1),
        );
    }

    #[cfg(feature = "gpu")]
    fn fill_expected(scene: &mut Scene, rect: Rect, scale: f64) {
        scene.fill(
            Fill::NonZero,
            Affine::scale(scale),
            Color::WHITE.to_peniko(),
            None,
            &rounded_shape(rect, 0.0),
        );
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn opacity_layers_cover_their_content_on_whole_device_pixels() {
        let mut engine = TextEngine::new();
        let first = area(10.5, 20.0, 30.0, 10.0);
        let second = area(100.0, 3.0, 10.5, 10.0);

        let actual = encoded(&mut engine, &group(0.5, &[white(first)]), 1.25);
        let mut expected = Scene::new();
        // 13.125, 25.0, 50.625, 37.5 rounded outward.
        push_expected(&mut expected, 0.5, [13.0, 25.0, 51.0, 38.0]);
        fill_expected(&mut expected, first, 1.25);
        expected.pop_layer();
        assert!(same_encoding(&actual, &expected));
        assert_eq!(actual.encoding().n_open_clips, 0);

        let actual = encoded(
            &mut engine,
            &group(0.5, &[white(first), white(second)]),
            1.0,
        );
        let mut expected = Scene::new();
        push_expected(&mut expected, 0.5, [10.0, 3.0, 111.0, 30.0]);
        fill_expected(&mut expected, first, 1.0);
        fill_expected(&mut expected, second, 1.0);
        expected.pop_layer();
        assert!(same_encoding(&actual, &expected));

        // A shadow counts with its whole area, and a NaN edge not at all.
        let commands = [
            shadow(first, 4.0, 8.0, 0.0, true),
            white(area(f32::NAN, 0.0, 10.0, 10.0)),
        ];
        assert_eq!(
            effects::plan_layers(&group(0.5, &commands), 1.0),
            [effects::LayerPlan::Layer(vello::kurbo::Rect::new(
                2.0, 0.0, 57.0, 46.0
            ))]
        );
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn opacity_layers_are_cut_by_clips_and_nest() {
        let mut engine = TextEngine::new();
        let clip = area(0.0, 0.0, 50.0, 50.0);
        let big = area(20.0, 20.0, 100.0, 100.0);

        // A clip outside cuts the layer, with its margin of one device pixel.
        let actual = encoded(
            &mut engine,
            &clipped(&[clip], &group(0.5, &[white(big)])),
            1.0,
        );
        let mut expected = Scene::new();
        expected.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &rounded_shape(clip, 0.0));
        push_expected(&mut expected, 0.5, [20.0, 20.0, 51.0, 51.0]);
        fill_expected(&mut expected, big, 1.0);
        expected.pop_layer();
        expected.pop_layer();
        assert!(same_encoding(&actual, &expected));
        assert_eq!(actual.encoding().n_open_clips, 0);

        // A clip inside stays inside, and cuts the layer just the same.
        let actual = encoded(
            &mut engine,
            &group(0.5, &clipped(&[clip], &[white(big)])),
            1.0,
        );
        let mut expected = Scene::new();
        push_expected(&mut expected, 0.5, [20.0, 20.0, 51.0, 51.0]);
        expected.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &rounded_shape(clip, 0.0));
        fill_expected(&mut expected, big, 1.0);
        expected.pop_layer();
        expected.pop_layer();
        assert!(same_encoding(&actual, &expected));
        assert_eq!(actual.encoding().n_open_clips, 0);

        // Nested layers: the outer one covers the inner content too.
        let first = area(0.0, 0.0, 10.0, 10.0);
        let second = area(40.0, 40.0, 10.0, 10.0);
        let mut inside = vec![white(first)];
        inside.extend(group(0.25, &[white(second)]));
        let actual = encoded(&mut engine, &group(0.5, &inside), 1.0);
        let mut expected = Scene::new();
        push_expected(&mut expected, 0.5, [0.0, 0.0, 50.0, 50.0]);
        fill_expected(&mut expected, first, 1.0);
        push_expected(&mut expected, 0.25, [40.0, 40.0, 50.0, 50.0]);
        fill_expected(&mut expected, second, 1.0);
        expected.pop_layer();
        expected.pop_layer();
        assert!(same_encoding(&actual, &expected));
        assert_eq!(actual.encoding().n_open_clips, 0);
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn opacity_layers_without_visible_content_or_need_are_not_encoded() {
        let mut engine = TextEngine::new();
        let clip = area(0.0, 0.0, 50.0, 50.0);
        let inside = area(10.0, 10.0, 10.0, 10.0);
        let outside = area(500.0, 500.0, 10.0, 10.0);
        let without = encoded(&mut engine, &clipped(&[clip], &[]), 1.0);

        for content in [
            vec![],
            vec![white(outside)],
            vec![white(area(10.0, 10.0, 0.0, 10.0))],
            drawing_commands(outside),
            group(0.5, &[white(outside)]),
            group(0.0, &[white(inside)]),
        ] {
            let list = clipped(&[clip], &group(0.5, &content));
            let scene = encoded(&mut engine, &list, 1.0);
            assert!(same_encoding(&scene, &without));
            assert_eq!(scene.encoding().n_open_clips, 0);
        }
        // Clips inside a hidden layer are still encoded and balanced.
        let list = group(0.5, &clipped(&[clip], &[white(outside)]));
        let scene = encoded(&mut engine, &list, 1.0);
        assert!(same_encoding(&scene, &without));
        assert_eq!(scene.encoding().n_open_clips, 0);
        for opacity in [0.0, -1.0] {
            let scene = encoded(&mut engine, &group(opacity, &[white(inside)]), 1.0);
            assert!(scene.encoding().is_empty());
        }
        // A hidden layer does not hide what follows it.
        let mut list = group(0.0, &[white(inside)]);
        list.push(white(inside));
        let mut expected = Scene::new();
        fill_expected(&mut expected, inside, 1.0);
        assert!(same_encoding(&encoded(&mut engine, &list, 1.0), &expected));
        for opacity in [1.0, 2.0, f32::NAN] {
            let scene = encoded(&mut engine, &group(opacity, &[white(inside)]), 1.0);
            assert!(same_encoding(&scene, &expected));
        }
    }

    #[test]
    fn converts_rgb8_colors_accurately() {
        let c = Color::from_rgb8(255, 0, 128);
        assert_eq!(c.r, 1.0);
        assert_eq!(c.g, 0.0);
        assert!((c.b - 128.0 / 255.0).abs() < 1e-6);
        assert_eq!(c.a, 1.0);
    }

    #[test]
    fn synthetic_embolden_covers_regular_fallback_real_bold_and_variable_wght() {
        let s16 = synthetic_embolden_strength(true, false, 16.0);
        let s32 = synthetic_embolden_strength(true, false, 32.0);
        assert!(s16 > 0.0);
        assert!((s32 - s16 * 2.0).abs() < 1e-9);

        assert_eq!(synthetic_embolden_strength(false, false, 16.0), 0.0);
        assert_eq!(synthetic_embolden_strength(false, true, 16.0), 0.0);
        assert_eq!(synthetic_embolden_strength(true, true, 16.0), 0.0);

        #[cfg(feature = "gpu")]
        {
            let e_faux = compute_font_embolden(true, false, 18.0);
            assert!(e_faux.amount.xx > 0.0 && e_faux.amount.yy == e_faux.amount.xx);
            let e_real = compute_font_embolden(false, false, 18.0);
            assert_eq!(e_real.amount, Diagonal2::new(0.0, 0.0));
            let e_var = compute_font_embolden(true, true, 18.0);
            assert_eq!(e_var.amount, Diagonal2::new(0.0, 0.0));
        }
    }

    #[test]
    fn prevalidated_surface_creation_never_allocates_or_configures_when_zero_or_over_limit() {
        for (w, h, limit, expect_ok, expect_allocs) in [
            (0, 600, 8192, true, 0),
            (800, 0, 8192, true, 0),
            (8192, 8192, 8192, true, 1),
            (8193, 600, 8192, false, 0),
            (600, 4097, 4096, false, 0),
        ] {
            let alloc_calls = Cell::new(0usize);
            let res = create_surface_prevalidated(
                w,
                h,
                || Ok(("dev", limit)),
                |_, alloc_w, alloc_h| {
                    alloc_calls.set(alloc_calls.get() + 1);
                    Ok((alloc_w, alloc_h))
                },
            );
            assert_eq!(res.is_ok(), expect_ok, "case {w}x{h} limit={limit}");
            assert_eq!(
                alloc_calls.get(),
                expect_allocs,
                "alloc calls for {w}x{h} limit={limit}"
            );
        }
    }

    #[test]
    fn device_health_ignores_stale_generation_notifications_and_withholds_commit_on_loss() {
        // Same-device surface recreation keeps generation 1 and never clears active state
        let mut health_same = DeviceHealth::new(1);
        assert_eq!(health_same.transition_on_device_selection(true), Ok(None));
        // If an uncaptured error arrives after frame-start health check and surface is Lost,
        // same-device recreation AND device-switch recreation must both surface Err without wiping it.
        assert!(health_same.record_uncaptured_error(1, "mid-frame validation".to_string()));
        assert!(health_same.transition_on_device_selection(true).is_err());
        assert!(health_same.transition_on_device_selection(false).is_err());
        assert_eq!(
            health_same.snapshot().1.as_deref(),
            Some("mid-frame validation")
        );

        // Genuine device switch with no fatal error advances generation; late gen-1 callbacks ignored.
        let mut health = DeviceHealth::new(1);
        assert!(health.record_device_lost(1, "Reset".to_string()));
        assert_eq!(
            classify_post_present_health(health.snapshot().0.as_deref(), None),
            Ok(FrameStatus::NeedsRedraw)
        );

        let gen2 = health
            .transition_on_device_selection(false)
            .unwrap()
            .expect("device switch advances generation");
        assert_eq!(gen2, 2);
        // Late notification from discarded generation 1 must be ignored
        assert!(!health.record_device_lost(1, "late lost".to_string()));
        assert!(!health.record_uncaptured_error(1, "late err".to_string()));
        assert_eq!(health.snapshot(), (None, None));
        assert_eq!(
            classify_post_present_health(None, None),
            Ok(FrameStatus::Rendered)
        );

        // Permanent error on active generation 2 fails post-present
        assert!(health.record_uncaptured_error(gen2, "validation".to_string()));
        let (lost, err) = health.snapshot();
        assert!(classify_post_present_health(lost.as_deref(), err.as_deref()).is_err());
    }

    #[test]
    fn surface_recovery_handles_zero_limits_loss_and_occlusion() {
        const MAX_DIM: u32 = 8192;

        assert_eq!(
            plan_surface_recovery(0, 600, MAX_DIM, true, None, None),
            SurfaceRecoveryPlan::SkipFrame
        );
        assert_eq!(
            plan_surface_recovery(800, 0, MAX_DIM, true, None, None),
            SurfaceRecoveryPlan::SkipFrame
        );
        assert_eq!(
            plan_surface_recovery(MAX_DIM, MAX_DIM, MAX_DIM, true, None, None),
            SurfaceRecoveryPlan::Proceed
        );
        assert!(matches!(
            plan_surface_recovery(MAX_DIM + 1, 600, MAX_DIM, true, None, None),
            SurfaceRecoveryPlan::Fatal(_)
        ));
        assert!(matches!(
            plan_surface_recovery(800, MAX_DIM + 1, MAX_DIM, true, None, None),
            SurfaceRecoveryPlan::Fatal(_)
        ));
        assert_eq!(
            plan_surface_recovery(800, 600, MAX_DIM, false, None, None),
            SurfaceRecoveryPlan::RecreateSurface
        );
        assert_eq!(
            plan_surface_recovery(800, 600, MAX_DIM, true, Some("Unknown: reset"), None),
            SurfaceRecoveryPlan::RecreateDeviceAndSurface
        );
        assert!(matches!(
            plan_surface_recovery(800, 600, MAX_DIM, true, None, Some("validation failed")),
            SurfaceRecoveryPlan::Fatal(_)
        ));

        assert!(!should_redraw_after_occlusion(false, true));
        assert!(!should_redraw_after_occlusion(false, false));
        assert!(should_redraw_after_occlusion(true, false));
    }

    #[test]
    fn single_pass_adapter_selection_returns_matched_item_or_clean_error() {
        let make = || {
            vec![
                ("Intel UHD Graphics".to_string(), 10u32),
                ("NVIDIA GeForce RTX 4090".to_string(), 20u32),
            ]
        };

        assert_eq!(select_adapter_by_name(None, make()), Ok(None));
        assert_eq!(select_adapter_by_name(Some("rtx"), make()), Ok(Some(20)));
        assert_eq!(select_adapter_by_name(Some("INTEL"), make()), Ok(Some(10)));

        let err = select_adapter_by_name(Some("NonExistentGPU"), make()).unwrap_err();
        assert!(err.contains("WGPU_ADAPTER_NAME"), "{err}");
        assert!(err.contains("NonExistentGPU"), "{err}");
        assert!(select_adapter_by_name::<u32>(Some("any"), Vec::new()).is_err());
    }

    #[test]
    fn acquire_fallback_recovers_on_device_lost_and_init_health_catches_errors() {
        // wgpu 30 can return CurrentSurfaceTexture::Validation alongside a device_lost callback.
        assert_eq!(
            classify_surface_acquire_fallback("Validation", Some("Unknown: reset"), None),
            SurfaceRecoveryPlan::RecreateDeviceAndSurface
        );
        // Any recorded uncaptured error remains fatal even if device_lost also fired.
        assert!(matches!(
            classify_surface_acquire_fallback(
                "Validation",
                Some("Unknown: reset"),
                Some("pipeline validation failed")
            ),
            SurfaceRecoveryPlan::Fatal(msg) if msg.contains("uncaptured error")
        ));
        // Healthy device with Validation acquire failure stays fatal.
        assert!(matches!(
            classify_surface_acquire_fallback("Validation", None, None),
            SurfaceRecoveryPlan::Fatal(msg) if msg.contains("Validation")
        ));

        // Post-init health verification
        assert_eq!(check_init_device_health(None, None), Ok(()));
        assert!(check_init_device_health(Some("reset"), None)
            .unwrap_err()
            .contains("device lost"));
        assert!(check_init_device_health(None, Some("shader compile"))
            .unwrap_err()
            .contains("uncaptured error"));
    }

    #[test]
    fn reconfigure_device_loss_skips_acquire_and_poisoned_health_lock_fails() {
        // Call-sequence regression: device lost during surface reconfigure MUST return
        // NeedsRedraw BEFORE get_current_texture() is called (preventing secondary NotConfigured).
        let health = std::sync::Mutex::new(DeviceHealth::new(1));
        let acquire_calls = Cell::new(0usize);
        let mut mock_surface = ();
        let res = reconfigure_then_acquire(
            &mut mock_surface,
            true,
            |_| {
                health
                    .lock()
                    .unwrap()
                    .record_device_lost(1, "Reset during configure".to_string());
            },
            || read_device_health_snapshot(&health),
            |_| {
                acquire_calls.set(acquire_calls.get() + 1);
                "acquired_texture"
            },
        );
        assert_eq!(res, Ok(Err(FrameStatus::NeedsRedraw)));
        assert_eq!(
            acquire_calls.get(),
            0,
            "acquire must not run after configure lost device"
        );

        // Healthy reconfigure proceeds to acquire.
        let healthy = std::sync::Mutex::new(DeviceHealth::new(1));
        let ok_res = reconfigure_then_acquire(
            &mut mock_surface,
            true,
            |_| {},
            || read_device_health_snapshot(&healthy),
            |_| {
                acquire_calls.set(acquire_calls.get() + 1);
                "acquired_texture"
            },
        );
        assert_eq!(ok_res, Ok(Ok("acquired_texture")));
        assert_eq!(acquire_calls.get(), 1);

        // Poisoned health Mutex must return Err instead of silently reporting healthy.
        let poisoned = std::sync::Mutex::new(DeviceHealth::new(1));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = poisoned.lock().unwrap();
            panic!("poison lock");
        }));
        let err = read_device_health_snapshot(&poisoned).unwrap_err();
        assert!(err.contains("poisoned"), "{err}");
    }

    #[test]
    fn outdated_reconfigure_rebuilds_blitter_when_format_changes_at_same_size() {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum MockFormat {
            Rgba8,
            Bgra8,
            Rgb10a2,
        }
        let preferred = [MockFormat::Rgba8, MockFormat::Bgra8];

        // Same dimensions (800x600), old format Bgra8 dropped, Rgba8 available ->
        // keep targets, switch format and rebuild blitter.
        let changed = plan_outdated_surface_reconfigure(
            800,
            600,
            800,
            600,
            MockFormat::Bgra8,
            &[MockFormat::Rgb10a2, MockFormat::Rgba8],
            &preferred,
        )
        .unwrap();
        assert_eq!(
            changed,
            OutdatedReconfigurePlan {
                target_format: MockFormat::Rgba8,
                rebuild_targets: false,
                rebuild_blitter: true,
            }
        );

        // Same dimensions and current format still supported -> no target or blitter rebuild.
        let unchanged = plan_outdated_surface_reconfigure(
            800,
            600,
            800,
            600,
            MockFormat::Bgra8,
            &[MockFormat::Rgba8, MockFormat::Bgra8],
            &preferred,
        )
        .unwrap();
        assert_eq!(
            unchanged,
            OutdatedReconfigurePlan {
                target_format: MockFormat::Bgra8,
                rebuild_targets: false,
                rebuild_blitter: false,
            }
        );

        // No supported format available -> clean Err.
        let err = plan_outdated_surface_reconfigure(
            800,
            600,
            800,
            600,
            MockFormat::Bgra8,
            &[MockFormat::Rgb10a2],
            &preferred,
        )
        .unwrap_err();
        assert!(err.contains("Rgba8Unorm"), "{err}");
    }

    #[test]
    fn resize_and_implicit_resize_renegotiate_format_before_configure() {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum Fmt {
            A,
            B,
            Unsupported,
        }
        struct RecordingBackend {
            size: (u32, u32),
            format: Fmt,
            blitter_format: Fmt,
            available: Vec<Fmt>,
            health: Mutex<DeviceHealth>,
            lose_on_configure: bool,
            events: std::cell::RefCell<Vec<&'static str>>,
            configured_formats: Vec<Fmt>,
            reconfig_calls: usize,
            acquire_calls: Cell<usize>,
        }
        impl RecordingBackend {
            fn new(format: Fmt, available: Vec<Fmt>) -> Self {
                Self {
                    size: (800, 600),
                    format,
                    blitter_format: format,
                    available,
                    health: Mutex::new(DeviceHealth::new(1)),
                    lose_on_configure: false,
                    events: std::cell::RefCell::new(Vec::new()),
                    configured_formats: Vec::new(),
                    reconfig_calls: 0,
                    acquire_calls: Cell::new(0),
                }
            }
        }
        impl ReconfigureBackend for RecordingBackend {
            type Format = Fmt;
            type Acquired = &'static str;

            fn current_size(&self) -> (u32, u32) {
                self.size
            }
            fn current_format(&self) -> Self::Format {
                self.format
            }
            fn preferred_formats(&self) -> &[Self::Format] {
                &[Fmt::A, Fmt::B]
            }
            fn query_available_formats(&self) -> Vec<Self::Format> {
                self.events.borrow_mut().push("query_caps");
                self.available.clone()
            }
            fn read_health(&self) -> Result<(Option<String>, Option<String>), String> {
                self.events.borrow_mut().push("read_health");
                read_device_health_snapshot(&self.health)
            }
            fn apply_reconfigure(
                &mut self,
                width: u32,
                height: u32,
                plan: OutdatedReconfigurePlan<Self::Format>,
            ) {
                self.reconfig_calls += 1;
                if plan.rebuild_targets {
                    self.size = (width, height);
                }
                if plan.rebuild_blitter {
                    self.format = plan.target_format;
                    self.blitter_format = plan.target_format;
                }
                self.configured_formats.push(self.format);
                self.events.borrow_mut().push("configure");
                if self.lose_on_configure {
                    self.health
                        .lock()
                        .unwrap()
                        .record_device_lost(1, "Reset during configure".to_string());
                }
            }
            fn acquire_texture(&self) -> Self::Acquired {
                self.acquire_calls.set(self.acquire_calls.get() + 1);
                self.events.borrow_mut().push("acquire");
                "frame"
            }
        }

        // 1. Explicit resize (acquire_after = false) when format A dropped and only B available:
        //    must configure ONLY with B and update blitter to B.
        let mut b_resize = RecordingBackend::new(Fmt::A, vec![Fmt::B]);
        assert_eq!(
            drive_surface_reconfigure(&mut b_resize, 900, 700, 8192, false, false),
            Ok(ReconfigureStepOutcome::NeedsRedraw)
        );
        assert_eq!(b_resize.configured_formats, vec![Fmt::B]);
        assert_eq!(b_resize.blitter_format, Fmt::B);
        assert_eq!(b_resize.reconfig_calls, 1);
        assert_eq!(b_resize.acquire_calls.get(), 0);

        // 2. Implicit resize in render_frame (acquire_after = true): renegotiates A -> B,
        //    updates blitter to B, checks health AFTER configure and BEFORE acquire.
        let mut b_implicit = RecordingBackend::new(Fmt::A, vec![Fmt::B]);
        assert_eq!(
            drive_surface_reconfigure(&mut b_implicit, 900, 700, 8192, false, true),
            Ok(ReconfigureStepOutcome::Acquired("frame"))
        );
        assert_eq!(b_implicit.configured_formats, vec![Fmt::B]);
        assert_eq!(b_implicit.blitter_format, Fmt::B);
        assert_eq!(b_implicit.reconfig_calls, 1);
        assert_eq!(b_implicit.acquire_calls.get(), 1);
        assert_eq!(
            *b_implicit.events.borrow(),
            vec![
                "read_health",
                "query_caps",
                "read_health",
                "configure",
                "read_health",
                "acquire"
            ]
        );

        // 3. Same-size Outdated (force_reconfigure = true): forces reconfigure and switches A -> B.
        let mut b_outdated = RecordingBackend::new(Fmt::A, vec![Fmt::B]);
        assert_eq!(
            drive_surface_reconfigure(&mut b_outdated, 800, 600, 8192, true, false),
            Ok(ReconfigureStepOutcome::NeedsRedraw)
        );
        assert_eq!(b_outdated.configured_formats, vec![Fmt::B]);
        assert_eq!(b_outdated.reconfig_calls, 1);
        assert_eq!(b_outdated.acquire_calls.get(), 0);

        // 4. Same-size normal resize (force_reconfigure = false): skips redundant reconfigure.
        let mut b_same = RecordingBackend::new(Fmt::A, vec![Fmt::B]);
        assert_eq!(
            drive_surface_reconfigure(&mut b_same, 800, 600, 8192, false, false),
            Ok(ReconfigureStepOutcome::Skipped)
        );
        assert_eq!(b_same.reconfig_calls, 0);
        assert_eq!(b_same.acquire_calls.get(), 0);

        // 5. Device lost during configure: skips acquire and returns NeedsRedraw.
        let mut b_lost = RecordingBackend::new(Fmt::A, vec![Fmt::B]);
        b_lost.lose_on_configure = true;
        assert_eq!(
            drive_surface_reconfigure(&mut b_lost, 900, 700, 8192, false, true),
            Ok(ReconfigureStepOutcome::NeedsRedraw)
        );
        assert_eq!(b_lost.reconfig_calls, 1);
        assert_eq!(b_lost.acquire_calls.get(), 0);

        // 6. Healthy device with no supported formats returns Err cleanly.
        let mut b_none = RecordingBackend::new(Fmt::A, vec![Fmt::Unsupported]);
        assert!(drive_surface_reconfigure(&mut b_none, 900, 700, 8192, false, true).is_err());
        assert_eq!(b_none.reconfig_calls, 0);
        assert_eq!(b_none.acquire_calls.get(), 0);
    }

    #[test]
    fn initial_and_recreated_instances_keep_the_window_display() {
        let seen_displays = std::cell::RefCell::new(Vec::<u64>::new());
        let mut lifecycle = DisplayInstanceLifecycle::init(0xDEAD_BEEF_u64, |disp| {
            seen_displays.borrow_mut().push(disp);
            Ok(format!("inst_1_{disp:#x}"))
        })
        .unwrap();
        assert_eq!(lifecycle.instance(), "inst_1_0xdeadbeef");

        // Post-device-loss recreation must receive the exact same owning window display handle.
        lifecycle
            .recreate(|disp| {
                seen_displays.borrow_mut().push(disp);
                Ok(format!("inst_2_{disp:#x}"))
            })
            .unwrap();
        assert_eq!(lifecycle.instance(), "inst_2_0xdeadbeef");
        assert_eq!(*seen_displays.borrow(), vec![0xDEAD_BEEF, 0xDEAD_BEEF]);
    }

    #[test]
    fn poisoned_device_callback_wakes_idle_loop_and_exits() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        // 1. Healthy lock: stale generation callback does NOT wake the event loop.
        let healthy = Mutex::new(DeviceHealth::new(2));
        let wakes_healthy = Arc::new(AtomicUsize::new(0));
        let wh = Arc::clone(&wakes_healthy);
        let wake_h: DeviceWakeupCallback = Arc::new(move || {
            wh.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(
            dispatch_device_health_callback(&healthy, &wake_h, |h| {
                h.record_device_lost(1, "stale gen 1".to_string())
            }),
            DeviceCallbackOutcome::IgnoredStaleGeneration
        );
        assert_eq!(wakes_healthy.load(Ordering::SeqCst), 0);

        // 2. Poisoned lock: BOTH device_lost and uncaptured_error callback paths MUST wake
        //    an idle event loop so the next health poll observes fatal poisoned-lock Err.
        let poisoned = Mutex::new(DeviceHealth::new(1));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = poisoned.lock().unwrap();
            panic!("poison health mutex");
        }));

        let wakes_lost = Arc::new(AtomicUsize::new(0));
        let wl = Arc::clone(&wakes_lost);
        let wake_lost: DeviceWakeupCallback = Arc::new(move || {
            wl.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(
            dispatch_device_health_callback(&poisoned, &wake_lost, |h| {
                h.record_device_lost(1, "Reset".to_string())
            }),
            DeviceCallbackOutcome::PoisonedLock
        );
        assert_eq!(wakes_lost.load(Ordering::SeqCst), 1);
        assert!(read_device_health_snapshot(&poisoned).is_err());

        let wakes_err = Arc::new(AtomicUsize::new(0));
        let we = Arc::clone(&wakes_err);
        let wake_err: DeviceWakeupCallback = Arc::new(move || {
            we.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(
            dispatch_device_health_callback(&poisoned, &wake_err, |h| {
                h.record_uncaptured_error(1, "validation".to_string())
            }),
            DeviceCallbackOutcome::PoisonedLock
        );
        assert_eq!(wakes_err.load(Ordering::SeqCst), 1);
        assert!(read_device_health_snapshot(&poisoned).is_err());
    }

    #[test]
    fn surface_recreation_classifies_loss_during_capability_query() {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum TestFmt {
            Rgba8,
            Bgra8,
            Rgb10a2,
        }

        struct MockRecreateBackend {
            available: Vec<TestFmt>,
            lost: Option<String>,
            uncaptured: Option<String>,
            configure_calls: usize,
        }

        impl SurfaceRecreationBackend for MockRecreateBackend {
            type Format = TestFmt;
            type Surface = TestFmt;

            fn preferred_formats(&self) -> &[Self::Format] {
                &[TestFmt::Rgba8, TestFmt::Bgra8]
            }

            fn query_available_formats(&self) -> Vec<Self::Format> {
                self.available.clone()
            }

            fn read_health(&self) -> Result<(Option<String>, Option<String>), String> {
                Ok((self.lost.clone(), self.uncaptured.clone()))
            }

            fn configure_with_format(&mut self, format: Self::Format) -> Self::Surface {
                self.configure_calls += 1;
                format
            }
        }

        // 1. Existing uncaptured error with empty capabilities preserves the original uncaptured error
        //    and NEVER calls configure.
        let mut uncaptured_backend = MockRecreateBackend {
            available: vec![],
            lost: Some("Reset".to_string()),
            uncaptured: Some("shader validation error".to_string()),
            configure_calls: 0,
        };
        let err = drive_surface_recreation_configure(&mut uncaptured_backend).unwrap_err();
        assert!(err.contains("shader validation error"), "{err}");
        assert_eq!(uncaptured_backend.configure_calls, 0);

        // 2. Pure device loss during capability query escalates cleanly to full device/surface
        //    rebuild instead of misreporting a format error, and NEVER calls configure.
        let mut lost_backend = MockRecreateBackend {
            available: vec![],
            lost: Some("DeviceLost: driver reset".to_string()),
            uncaptured: None,
            configure_calls: 0,
        };
        assert_eq!(
            drive_surface_recreation_configure(&mut lost_backend),
            Ok(SurfaceRecreationOutcome::RecreateDeviceAndSurface)
        );
        assert_eq!(lost_backend.configure_calls, 0);

        // 3. Healthy device with no compatible format returns format error and NEVER calls configure.
        let mut unsupported_backend = MockRecreateBackend {
            available: vec![TestFmt::Rgb10a2],
            lost: None,
            uncaptured: None,
            configure_calls: 0,
        };
        let fmt_err = drive_surface_recreation_configure(&mut unsupported_backend).unwrap_err();
        assert!(fmt_err.contains("Rgba8Unorm or Bgra8Unorm"), "{fmt_err}");
        assert_eq!(unsupported_backend.configure_calls, 0);

        // 4. Compatible format configures once with the chosen format.
        let mut ok_backend = MockRecreateBackend {
            available: vec![TestFmt::Rgb10a2, TestFmt::Bgra8],
            lost: None,
            uncaptured: None,
            configure_calls: 0,
        };
        assert_eq!(
            drive_surface_recreation_configure(&mut ok_backend),
            Ok(SurfaceRecreationOutcome::Configured(TestFmt::Bgra8))
        );
        assert_eq!(ok_backend.configure_calls, 1);
    }

    #[test]
    fn lost_surface_support_probe_prioritizes_device_health() {
        #[derive(Clone, Copy, PartialEq)]
        enum Query {
            Support,
            Formats,
        }
        struct Backend {
            supported: bool,
            fault: Option<Query>,
            fatal: bool,
            health: Mutex<DeviceHealth>,
            probes: Cell<usize>,
            queries: Cell<usize>,
            switches: usize,
            rebuilds: usize,
            device: usize,
            configures: [usize; 2],
            acquires: [Cell<usize>; 2],
        }
        impl Backend {
            fn inject(&self, at: Query) {
                if self.fault == Some(at) {
                    let mut h = self.health.lock().unwrap();
                    h.record_device_lost(0, "device reset".into());
                    if self.fatal {
                        h.record_uncaptured_error(0, "original driver fault".into());
                    }
                }
            }

            fn replace_device(&mut self) {
                self.device = 1;
                self.health.get_mut().unwrap().advance_generation();
            }
        }
        impl LostSurfaceBackend for Backend {
            type RawSurface = ();
            fn probe_support(&self, _: &()) -> bool {
                self.probes.set(self.probes.get() + 1);
                self.inject(Query::Support);
                self.supported
            }
            fn active_health(&self) -> Result<(Option<String>, Option<String>), String> {
                read_device_health_snapshot(&self.health)
            }
            fn configure_current(&mut self, _: ()) -> Result<SurfaceRecreationOutcome<()>, String> {
                drive_surface_recreation_configure(self)
            }
            fn switch_adapter(&mut self, _: ()) -> Result<(), String> {
                self.switches += 1;
                self.replace_device();
                Ok(())
            }
            fn rebuild_device_and_surface(&mut self) -> Result<(), String> {
                self.rebuilds += 1;
                self.replace_device();
                Ok(())
            }
        }
        impl SurfaceRecreationBackend for Backend {
            type Format = u8;
            type Surface = ();
            fn preferred_formats(&self) -> &[u8] {
                &[1]
            }
            fn query_available_formats(&self) -> Vec<u8> {
                self.queries.set(self.queries.get() + 1);
                self.inject(Query::Formats);
                vec![1]
            }
            fn read_health(&self) -> Result<(Option<String>, Option<String>), String> {
                self.active_health()
            }
            fn configure_with_format(&mut self, _: u8) {
                self.configures[self.device] += 1;
            }
        }
        impl ReconfigureBackend for Backend {
            type Format = u8;
            type Acquired = ();
            fn current_size(&self) -> (u32, u32) {
                (640, 480)
            }
            fn current_format(&self) -> u8 {
                1
            }
            fn preferred_formats(&self) -> &[u8] {
                &[1]
            }
            fn query_available_formats(&self) -> Vec<u8> {
                SurfaceRecreationBackend::query_available_formats(self)
            }
            fn read_health(&self) -> Result<(Option<String>, Option<String>), String> {
                self.active_health()
            }
            fn apply_reconfigure(&mut self, _: u32, _: u32, _: OutdatedReconfigurePlan<u8>) {
                self.configures[self.device] += 1;
            }
            fn acquire_texture(&self) {
                let n = &self.acquires[self.device];
                n.set(n.get() + 1);
            }
        }
        let backend = |supported, fault, fatal| Backend {
            supported,
            fault,
            fatal,
            health: Mutex::default(),
            probes: Cell::new(0),
            queries: Cell::new(0),
            switches: 0,
            rebuilds: 0,
            device: 0,
            configures: [0; 2],
            acquires: Default::default(),
        };
        for (supported, fault) in [
            (false, Some(Query::Support)),
            (true, Some(Query::Support)),
            (true, Some(Query::Formats)),
            (false, None),
            (true, None),
        ] {
            for fatal in [false, true] {
                let mut b = backend(supported, fault, fatal);
                let result = recover_lost_surface(&mut b, ());
                assert_eq!(b.probes.get(), 1);
                assert_eq!(
                    b.queries.get(),
                    usize::from(supported && fault != Some(Query::Support))
                );
                assert_eq!(b.switches, usize::from(!supported && fault.is_none()));
                assert_eq!(b.rebuilds, usize::from(fault.is_some() && !fatal));
                assert_eq!(b.configures[0], usize::from(supported && fault.is_none()));
                if fatal && fault.is_some() {
                    assert_eq!(result.unwrap_err(), "GPU uncaptured error while querying surface capabilities: original driver fault");
                } else {
                    result.unwrap();
                    assert_eq!(
                        drive_surface_reconfigure(&mut b, 640, 480, 8192, false, true),
                        Ok(ReconfigureStepOutcome::Acquired(()))
                    );
                    assert_eq!(b.acquires[b.device].get(), 1);
                }
                assert_eq!(
                    b.acquires[0].get(),
                    usize::from(supported && fault.is_none())
                );
            }
        }

        // The explicit/implicit resize and Outdated paths query the same capabilities.
        for fatal in [false, true] {
            let mut b = backend(true, Some(Query::Formats), fatal);
            let result = drive_surface_reconfigure(&mut b, 640, 480, 8192, true, true);
            if fatal {
                assert_eq!(result.unwrap_err(), "GPU uncaptured error while querying surface capabilities: original driver fault");
            } else {
                assert_eq!(result, Ok(ReconfigureStepOutcome::RecreateDeviceAndSurface));
            }
            assert_eq!(b.configures[0], 0);
            assert_eq!(b.acquires[0].get(), 0);
        }
    }

    #[test]
    fn failed_device_rebuild_keeps_active_health_generation() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let display = Arc::new(());
        let mut instances =
            DisplayInstanceLifecycle::init(Arc::clone(&display), |_| Ok("old")).unwrap();
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake: DeviceWakeupCallback = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            })
        };
        let (old, old_callbacks) =
            build_with_device_health(&Mutex::default(), &wake, |health, callbacks| {
                Ok((health, callbacks))
            })
            .unwrap();
        old_callbacks.record(|h, gen| h.record_device_lost(gen, "original loss".into()));

        let mut failed_callbacks = None;
        let result = instances.rebuild_with_factory(
            |d| {
                assert!(Arc::ptr_eq(&d, &display));
                Ok("failed")
            },
            |_| {
                build_with_device_health(&old, &wake, |_, callbacks| {
                    callbacks.record(|h, gen| h.record_device_lost(gen, "candidate loss".into()));
                    failed_callbacks = Some(callbacks);
                    Err::<(), _>("renderer construction failed".into())
                })
            },
        );
        let failed = failed_callbacks.unwrap();
        assert_eq!(result.unwrap_err(), "renderer construction failed");
        assert_eq!(*instances.instance(), "old");
        assert_eq!(
            old.lock().unwrap().current_generation,
            old_callbacks.generation
        );
        failed.record(|h, gen| h.record_uncaptured_error(gen, "late failed candidate".into()));
        assert_eq!(
            read_device_health_snapshot(&old),
            Ok((Some("original loss".into()), None))
        );
        assert_eq!(wakes.load(Ordering::SeqCst), 1);

        // Even a nominally successful factory cannot install an unhealthy candidate.
        let faulted = build_with_device_health(&old, &wake, |health, callbacks| {
            callbacks
                .record(|h, gen| h.record_uncaptured_error(gen, "candidate validation".into()));
            Ok(health)
        })
        .unwrap_err();
        assert_eq!(
            faulted,
            "GPU uncaptured error during initialization: candidate validation"
        );
        assert_eq!(
            old.lock().unwrap().current_generation,
            old_callbacks.generation
        );

        let (new, new_callbacks) = instances
            .rebuild_with_factory(
                |d| {
                    assert!(Arc::ptr_eq(&d, &display));
                    Ok("replacement")
                },
                |_| {
                    build_with_device_health(&old, &wake, |health, callbacks| {
                        Ok((health, callbacks))
                    })
                },
            )
            .unwrap();
        assert_eq!(*instances.instance(), "replacement");
        old_callbacks.record(|h, gen| h.record_uncaptured_error(gen, "late old device".into()));
        failed.record(|h, gen| h.record_device_lost(gen, "late failed device".into()));
        assert_eq!(read_device_health_snapshot(&new), Ok((None, None)));
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        let raced = build_with_device_health(&new, &wake, |healthy_candidate, _| {
            new_callbacks.record(|h, gen| h.record_uncaptured_error(gen, "active fault".into()));
            Ok(healthy_candidate)
        })
        .unwrap_err();
        assert_eq!(raced, "GPU uncaptured error: active fault");
        assert_eq!(
            new.lock().unwrap().current_generation,
            new_callbacks.generation
        );
        assert_eq!(
            read_device_health_snapshot(&new),
            Ok((None, Some("active fault".into())))
        );
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn device_rebuild_uses_original_display_through_production_factory() {
        let seen_displays = std::cell::RefCell::new(Vec::new());
        let mut lifecycle = DisplayInstanceLifecycle::init(0xCAFE_BABE_u64, |disp| {
            seen_displays.borrow_mut().push(disp);
            Ok(format!("inst_init_{disp:#x}"))
        })
        .unwrap();
        assert_eq!(lifecycle.instance(), "inst_init_0xcafebabe");

        // A failing state build inside the production `rebuild_with_factory` entry still passes
        // the original display handle and leaves the prior instance intact.
        let failed = lifecycle.rebuild_with_factory(
            |disp| {
                seen_displays.borrow_mut().push(disp);
                Ok(format!("inst_failed_{disp:#x}"))
            },
            |_inst| Err::<(), String>("adapter request failed".to_string()),
        );
        assert!(failed.is_err());
        assert_eq!(lifecycle.instance(), "inst_init_0xcafebabe");

        // Successful rebuild through the exact production `rebuild_with_factory` entry receives
        // the same original display handle and commits the replacement instance + built state.
        let built_state = lifecycle
            .rebuild_with_factory(
                |disp| {
                    seen_displays.borrow_mut().push(disp);
                    Ok(format!("inst_rebuilt_{disp:#x}"))
                },
                |inst| Ok(format!("device_for_{inst}")),
            )
            .unwrap();
        assert_eq!(lifecycle.instance(), "inst_rebuilt_0xcafebabe");
        assert_eq!(built_state, "device_for_inst_rebuilt_0xcafebabe");
        assert_eq!(
            *seen_displays.borrow(),
            vec![0xCAFE_BABE, 0xCAFE_BABE, 0xCAFE_BABE]
        );
    }

    #[test]
    fn guarded_error_format_and_drop_stay_inside_startup_boundary() {
        struct DriverError<'a> {
            fail_format: bool,
            drops: &'a Cell<usize>,
        }
        impl fmt::Display for DriverError<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                if self.fail_format {
                    panic!("driver error formatting failed");
                }
                f.write_str("primary driver error")
            }
        }
        impl Drop for DriverError<'_> {
            fn drop(&mut self) {
                self.drops.set(self.drops.get() + 1);
                panic!("driver error destructor failed");
            }
        }
        for (fail_format, expected) in [
            (true, "GPU startup: driver error formatting failed"),
            (false, "GPU startup: primary driver error"),
        ] {
            let drops = Cell::new(0);
            let result = run_with_suppressed_panic_hook("GPU startup", || {
                Err::<(), _>(DriverError {
                    fail_format,
                    drops: &drops,
                })
            });
            assert_eq!(result.unwrap_err(), expected);
            assert_eq!(drops.get(), 1);
        }
    }

    #[test]
    fn device_callback_nested_payload_drop_still_wakes_once_outside_lock() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::TryLockError;

        struct NestedPayload(bool);
        impl Drop for NestedPayload {
            fn drop(&mut self) {
                if self.0 {
                    std::panic::panic_any(Self(false));
                }
                panic!("secondary payload destructor");
            }
        }
        let health = Arc::new(Mutex::new(DeviceHealth::new(2)));
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakeup: DeviceWakeupCallback = {
            let health = Arc::clone(&health);
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                assert!(matches!(health.try_lock(), Err(TryLockError::Poisoned(_))));
                wakes.fetch_add(1, Ordering::SeqCst);
            })
        };
        assert_eq!(
            dispatch_device_health_callback(&health, &wakeup, |h| h
                .record_device_lost(1, "stale".into())),
            DeviceCallbackOutcome::IgnoredStaleGeneration,
        );
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        assert_eq!(
            dispatch_device_health_callback(&health, &wakeup, |_| std::panic::panic_any(
                NestedPayload(true)
            )),
            DeviceCallbackOutcome::PoisonedLock,
        );
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn device_callback_that_first_poisons_lock_wakes_once_outside_lock() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::TryLockError;

        let health = Arc::new(Mutex::new(DeviceHealth::new(2)));

        // Healthy lock with stale generation: 0 wakeups.
        let stale_wakes = Arc::new(AtomicUsize::new(0));
        let sw = Arc::clone(&stale_wakes);
        let stale_cb: DeviceWakeupCallback = Arc::new(move || {
            sw.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(
            dispatch_device_health_callback(&health, &stale_cb, |h| {
                h.record_device_lost(1, "stale gen 1".to_string())
            }),
            DeviceCallbackOutcome::IgnoredStaleGeneration
        );
        assert_eq!(stale_wakes.load(Ordering::SeqCst), 0);

        // First call that itself panics inside `record(&mut guard)` poisons the healthy lock,
        // drops the MutexGuard inside the catch boundary, and invokes `wakeup` EXACTLY ONCE
        // outside the lock so the woken idle loop can immediately inspect the poisoned lock.
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_observed_unlocked_poison = Arc::new(AtomicBool::new(false));
        let w_cnt = Arc::clone(&wakes);
        let w_obs = Arc::clone(&wake_observed_unlocked_poison);
        let h_for_wake = Arc::clone(&health);
        let wakeup: DeviceWakeupCallback = Arc::new(move || {
            w_cnt.fetch_add(1, Ordering::SeqCst);
            // If the mutex were still locked, `try_lock()` would return `WouldBlock`; observing
            // `TryLockError::Poisoned` proves the guard already unlocked AND poisoned the mutex!
            if matches!(h_for_wake.try_lock(), Err(TryLockError::Poisoned(_))) {
                w_obs.store(true, Ordering::SeqCst);
            }
        });

        let outcome = dispatch_device_health_callback(&health, &wakeup, |_h| {
            panic!("first-time lock poisoning inside device callback");
        });
        assert_eq!(outcome, DeviceCallbackOutcome::PoisonedLock);
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        assert!(
            wake_observed_unlocked_poison.load(Ordering::SeqCst),
            "wakeup must run outside the mutex after first-time poisoning completes"
        );
        let poll_err = read_device_health_snapshot(&health).unwrap_err();
        assert!(poll_err.contains("poisoned"), "{poll_err}");
    }
}
