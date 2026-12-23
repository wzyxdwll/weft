//! Static visual effects (RFC 0014): gradient fills, box shadows and opacity layers.
//!
//! The paint types are free of GPU types. The geometry and the Vello encoding need the `gpu`
//! feature.

use crate::Color;
use std::sync::Arc;

#[cfg(feature = "gpu")]
use crate::{clip_bounds, command_bounds, rounded_shape, Bounds, PaintCommand};
#[cfg(feature = "gpu")]
use vello::kurbo::{Affine, BezPath, Point, Shape};
#[cfg(feature = "gpu")]
use vello::peniko::{ColorStop, Fill, Gradient as PenikoGradient};
#[cfg(feature = "gpu")]
use vello::Scene;
#[cfg(feature = "gpu")]
use weft_layout::Rect;

/// Shape of a [`Gradient`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GradientKind {
    /// CSS `linear-gradient(<angle>deg, ...)`: `angle` is in degrees, 0 points up, 90 right and
    /// 180 down. The line runs through the center of the box and is long enough for the corners to
    /// get the first and the last color. A non-finite angle paints nothing.
    Linear { angle: f32 },
    /// CSS `radial-gradient(...)`: an ellipse around the center of the box, with its proportions,
    /// that reaches the last color in the corners.
    Radial,
}

/// A gradient over a box. The colors are evenly spaced and interpolated in sRGB with
/// premultiplied alpha.
///
/// One color paints like a plain fill. Nothing is painted for no colors, for colors that all have
/// alpha 0, or for a box without a positive width and height.
#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    pub kind: GradientKind,
    pub colors: Arc<[Color]>,
}

/// What fills the background of a box.
#[derive(Debug, Clone, PartialEq)]
pub enum BoxFill {
    Color(Color),
    Gradient(Gradient),
}

impl From<Color> for BoxFill {
    fn from(color: Color) -> Self {
        Self::Color(color)
    }
}

/// Flattening tolerance for the curves of a path, in logical pixels.
#[cfg(feature = "gpu")]
pub(crate) fn path_tolerance(scale_factor: f64) -> f64 {
    0.1 / scale_factor.clamp(1.0, 16.0)
}

#[cfg(feature = "gpu")]
fn has_area(rect: Rect) -> bool {
    rect.width > 0.0 && rect.height > 0.0
}

#[cfg(feature = "gpu")]
fn gradient_paints(rect: Rect, gradient: &Gradient) -> bool {
    let angle_is_usable = match gradient.kind {
        GradientKind::Linear { angle } => angle.is_finite(),
        GradientKind::Radial => true,
    };
    has_area(rect) && angle_is_usable && gradient.colors.iter().any(|color| color.a != 0.0)
}

/// Start and end of the CSS gradient line of `angle` degrees over `rect`.
#[cfg(feature = "gpu")]
pub(crate) fn linear_gradient_line(rect: Rect, angle: f32) -> (Point, Point) {
    let (width, height) = (f64::from(rect.width), f64::from(rect.height));
    let center = Point::new(
        f64::from(rect.x) + width * 0.5,
        f64::from(rect.y) + height * 0.5,
    );
    let (sin, cos) = f64::from(angle).to_radians().sin_cos();
    let half = ((width * sin).abs() + (height * cos).abs()) * 0.5;
    let (dx, dy) = (sin * half, -cos * half);
    (
        Point::new(center.x - dx, center.y - dy),
        Point::new(center.x + dx, center.y + dy),
    )
}

/// Maps the unit circle to the ellipse of a radial gradient over `rect`: around the center, with
/// the proportions of the box, through its corners.
#[cfg(feature = "gpu")]
pub(crate) fn radial_gradient_transform(rect: Rect) -> Affine {
    let (width, height) = (f64::from(rect.width), f64::from(rect.height));
    let center = (
        f64::from(rect.x) + width * 0.5,
        f64::from(rect.y) + height * 0.5,
    );
    Affine::translate(center)
        * Affine::scale_non_uniform(
            width * 0.5 * std::f64::consts::SQRT_2,
            height * 0.5 * std::f64::consts::SQRT_2,
        )
}

/// Evenly spaced stops, at `i / (n - 1)`.
#[cfg(feature = "gpu")]
pub(crate) fn color_stops(colors: &[Color]) -> Vec<ColorStop> {
    let last = colors.len().saturating_sub(1).max(1) as f32;
    colors
        .iter()
        .enumerate()
        .map(|(index, color)| ColorStop::from((index as f32 / last, color.to_peniko())))
        .collect()
}

#[cfg(feature = "gpu")]
pub(crate) fn encode_gradient(
    scene: &mut Scene,
    scale: Affine,
    rect: Rect,
    radius: f32,
    gradient: &Gradient,
) {
    if !gradient_paints(rect, gradient) {
        return;
    }
    let shape = rounded_shape(rect, radius);
    if let [color] = *gradient.colors {
        scene.fill(Fill::NonZero, scale, color.to_peniko(), None, &shape);
        return;
    }
    // Peniko's defaults are what CSS does for these colors: interpolation in sRGB with
    // premultiplied alpha, and the end colors padded beyond the line.
    let stops = color_stops(&gradient.colors);
    let (brush, brush_transform) = match gradient.kind {
        GradientKind::Linear { angle } => {
            let (start, end) = linear_gradient_line(rect, angle);
            (PenikoGradient::new_linear(start, end), None)
        }
        GradientKind::Radial => (
            PenikoGradient::new_radial(Point::ORIGIN, 1.0),
            Some(radial_gradient_transform(rect)),
        ),
    };
    let brush = brush.with_stops(stops.as_slice());
    scene.fill(Fill::NonZero, scale, &brush, brush_transform, &shape);
}

/// The operands of a [`PaintCommand::DrawShadow`].
#[cfg(feature = "gpu")]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Shadow {
    pub rect: Rect,
    pub radius: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    pub blur: f32,
    pub color: Color,
    pub under_box: bool,
}

#[cfg(feature = "gpu")]
impl Shadow {
    /// The operands of `cmd`, when it is a shadow.
    pub(crate) fn of(cmd: &PaintCommand) -> Option<Self> {
        let PaintCommand::DrawShadow {
            rect,
            radius,
            offset_x,
            offset_y,
            blur,
            color,
            under_box,
        } = *cmd
        else {
            return None;
        };
        Some(Self {
            rect,
            radius,
            offset_x,
            offset_y,
            blur,
            color,
            under_box,
        })
    }

    fn paints(&self) -> bool {
        has_area(self.rect) && self.color.a != 0.0
    }

    fn std_dev(&self) -> f64 {
        // Also turns a NaN or negative blur into a hard edge.
        f64::from(self.blur).max(0.0) * 0.5
    }

    /// The box moved by the offset.
    pub(crate) fn shape(&self) -> vello::kurbo::Rect {
        let x = f64::from(self.rect.x) + f64::from(self.offset_x);
        let y = f64::from(self.rect.y) + f64::from(self.offset_y);
        vello::kurbo::Rect::new(
            x,
            y,
            x + f64::from(self.rect.width),
            y + f64::from(self.rect.height),
        )
    }

    /// Everything the shadow paints: beyond three standard deviations, even a black shadow stays
    /// below half a color level.
    pub(crate) fn area(&self) -> vello::kurbo::Rect {
        let reach = 3.0 * self.std_dev();
        self.shape().inflate(reach, reach)
    }

    pub(crate) fn encode(&self, scene: &mut Scene, scale_factor: f64) {
        if !self.paints() {
            return;
        }
        let scale = Affine::scale(scale_factor);
        // Vello's shader takes the radius as it is and turns the coverage negative for one that
        // is larger than the box allows.
        let half = self.rect.width.min(self.rect.height) * 0.5;
        let radius = f64::from(self.radius.min(half).max(0.0));
        let std_dev = self.std_dev();
        let hard = std_dev == 0.0;
        let area = self.area();
        // A clip edge on the edge of a hard shadow would pale it: both are antialiased.
        let margin = if hard { 1.0 / scale_factor } else { 0.0 };
        let cutout = (!self.under_box).then(|| {
            cutout_path(
                area.inflate(margin, margin),
                crate::kurbo_rect(self.rect),
                radius,
                path_tolerance(scale_factor),
            )
        });
        if hard {
            // Vello's blur has a hard edge without antialiasing at 0, so this is a plain fill.
            if let Some(cutout) = &cutout {
                scene.push_clip_layer(Fill::NonZero, scale, cutout);
            }
            let shape = self.shape().to_rounded_rect(radius);
            scene.fill(Fill::NonZero, scale, self.color.to_peniko(), None, &shape);
            if cutout.is_some() {
                scene.pop_layer();
            }
            return;
        }
        // Vello's blur shader samples the corner of a pixel, not its center, which puts the
        // shadow half a device pixel right and down. Only the blurred rectangle is moved back;
        // the area it is painted in stays.
        let half_pixel = 0.5 / scale_factor;
        let blurred = self.shape() - vello::kurbo::Vec2::new(half_pixel, half_pixel);
        // The shader evaluates `erf(x / s)` for the parameter `s` where a Gaussian needs
        // `erf(x / (std_dev * sqrt(2)))`.
        let s = std_dev * std::f64::consts::SQRT_2;
        let color = self.color.to_peniko();
        match &cutout {
            Some(cutout) => {
                scene.draw_blurred_rounded_rect_in(cutout, scale, blurred, color, radius, s, false);
            }
            None => {
                scene.draw_blurred_rounded_rect_in(&area, scale, blurred, color, radius, s, false);
            }
        }
    }
}

/// A path that covers `area` without the rounded box, for the nonzero fill rule.
///
/// The outer contour also covers the box: where the box stuck out of it, the reversed subpath
/// would fill the hole instead of cutting it.
#[cfg(feature = "gpu")]
pub(crate) fn cutout_path(
    area: vello::kurbo::Rect,
    border_box: vello::kurbo::Rect,
    radius: f64,
    tolerance: f64,
) -> BezPath {
    let mut path = area.union(border_box).to_path(tolerance);
    let hole = border_box.to_rounded_rect(radius).to_path(tolerance);
    path.extend(hole.reverse_subpaths());
    path
}

/// How to encode one [`PaintCommand::PushOpacity`].
#[cfg(feature = "gpu")]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum LayerPlan {
    /// Opaque: the content is encoded without a layer.
    Opaque,
    /// Nothing in it is visible: neither a layer nor its content is encoded.
    Hidden,
    /// A layer over this rectangle, in device pixels.
    Layer(vello::kurbo::Rect),
}

#[cfg(feature = "gpu")]
fn paints(cmd: &PaintCommand) -> bool {
    match cmd {
        PaintCommand::FillRoundedRect { color, .. } => color.a != 0.0,
        PaintCommand::FillGradient { rect, gradient, .. } => gradient_paints(*rect, gradient),
        PaintCommand::DrawShadow { .. } => Shadow::of(cmd).is_some_and(|shadow| shadow.paints()),
        // The size tests of the two text encoders.
        PaintCommand::DrawText { rect, .. } => !(rect.width <= 0.0 || rect.height <= 0.0),
        PaintCommand::DrawTextLine { rect, .. } => has_area(*rect),
        _ => true,
    }
}

/// The part of `bounds` inside `clip`. A NaN edge of either side is ignored.
#[cfg(feature = "gpu")]
fn cut(bounds: Bounds, clip: Bounds) -> Bounds {
    Bounds {
        x0: bounds.x0.max(clip.x0),
        y0: bounds.y0.max(clip.y0),
        x1: bounds.x1.min(clip.x1),
        y1: bounds.y1.min(clip.y1),
    }
}

/// Grow `union` by `bounds`. A NaN edge is ignored.
#[cfg(feature = "gpu")]
fn unite(union: &mut Bounds, bounds: Bounds) {
    union.x0 = union.x0.min(bounds.x0);
    union.y0 = union.y0.min(bounds.y0);
    union.x1 = union.x1.max(bounds.x1);
    union.y1 = union.y1.max(bounds.y1);
}

/// The plan of every `PushOpacity`, in the order of the commands, found in one pass.
///
/// A layer covers what shows of its content inside the clips around that content, on whole device
/// pixels: an unrounded layer edge would pale the antialiased edge of the content.
#[cfg(feature = "gpu")]
pub(crate) fn plan_layers(commands: &[PaintCommand], scale_factor: f64) -> Vec<LayerPlan> {
    const NOTHING: Bounds = Bounds {
        x0: f64::INFINITY,
        y0: f64::INFINITY,
        x1: f64::NEG_INFINITY,
        y1: f64::NEG_INFINITY,
    };
    struct Open {
        index: usize,
        opacity: f32,
        union: Bounds,
    }
    fn close(layer: Open, open: &mut [Open], plans: &mut [LayerPlan], scale_factor: f64) {
        if layer.opacity <= 0.0 {
            return;
        }
        if let Some(parent) = open.last_mut() {
            unite(&mut parent.union, layer.union);
        }
        if layer.opacity >= 1.0 || layer.opacity.is_nan() {
            plans[layer.index] = LayerPlan::Opaque;
            return;
        }
        let rect = layer.union;
        let device = vello::kurbo::Rect::new(
            (rect.x0 * scale_factor).floor(),
            (rect.y0 * scale_factor).floor(),
            (rect.x1 * scale_factor).ceil(),
            (rect.y1 * scale_factor).ceil(),
        );
        if device.x0 < device.x1 && device.y0 < device.y1 {
            plans[layer.index] = LayerPlan::Layer(device);
        }
    }

    let margin = 1.0 / scale_factor;
    let mut plans = Vec::new();
    let mut clips: Vec<Bounds> = Vec::new();
    let mut open: Vec<Open> = Vec::new();
    for cmd in commands {
        match cmd {
            PaintCommand::PushClip { rect, .. } => {
                let bounds = clip_bounds(*rect, margin, clips.last());
                clips.push(bounds);
            }
            PaintCommand::PopClip => {
                clips.pop();
            }
            PaintCommand::PushOpacity { opacity } => {
                open.push(Open {
                    index: plans.len(),
                    opacity: *opacity,
                    union: NOTHING,
                });
                plans.push(LayerPlan::Hidden);
            }
            PaintCommand::PopOpacity => {
                if let Some(layer) = open.pop() {
                    close(layer, &mut open, &mut plans, scale_factor);
                }
            }
            _ => {
                let (Some(layer), Some(bounds)) = (open.last_mut(), command_bounds(cmd)) else {
                    continue;
                };
                let clip = clips.last();
                if paints(cmd) && !clip.is_some_and(|clip| bounds.is_outside(*clip)) {
                    let shown = clip.map_or(bounds, |clip| cut(bounds, *clip));
                    unite(&mut layer.union, shown);
                }
            }
        }
    }
    while let Some(layer) = open.pop() {
        close(layer, &mut open, &mut plans, scale_factor);
    }
    plans
}
