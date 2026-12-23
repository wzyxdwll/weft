use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use weft_compiler::program::{
    ActionId, Align, CallViewNode, Component, ComponentId, ElementViewNode, LoopVarId, NodeId,
    NodeLength, NodeStyle, TypedExpr, ViewNodeKind,
};
use weft_compiler::{
    BuiltinElement, ExecutableProgram, PixelRange, StyleBranchSelection, StyleColor, StyleFill,
    StyleGradientKind, StyleNumber, StyleWeight, ThemeValues, MAX_GRADIENT_COLORS, MAX_LAYOUT_DIM,
};
use weft_layout::{
    compute_layout, AlignItems, FlexDirection, JustifyContent, LayoutNodeResult, LayoutNodeSpec,
    LayoutStyle, LeafContent, Rect, Size, TextLeaf,
};
use weft_render::{
    BoxFill, Color, DisplayList, FontWeight, Gradient, GradientKind, PaintCommand, TextAlign,
};
use weft_syntax::Rgba8;

#[cfg(any(test, feature = "test-support"))]
use crate::input::EmptyTextQuery;
use crate::input::{scalar_to_byte, TextQuery};
use crate::live::{InstanceId, LiveComponent, LoopEnv, LoopKey};
use crate::reload::MigrationContext;
use crate::value::{Compound, ThemeIdentity, Value};

/// Maximum cumulative UTF-8 text bytes presented across all `Text`, `Button` and `TextInput`
/// elements in a single frame (checked before text measurement / shaping, independent of
/// component storage). A `TextInput` is charged for its displayed line (RFC 0011 Limits).
pub const DEFAULT_MAX_FRAME_TEXT_BYTES: usize = 512 * 1024;
/// Maximum rendered built-in elements in a single frame (RFC 0007 Limits).
pub(crate) const MAX_RENDERED_ELEMENTS: usize = 20_000;
/// Maximum rendered built-in element nesting depth, with root elements at depth 1 (RFC 0007 Limits).
pub(crate) const MAX_RENDERED_ELEMENT_DEPTH: usize = 256;
/// Maximum number of elements with an opacity above 0 and below 1 that enclose each other,
/// counting the element itself (RFC 0014). Each is a layer in the renderer, which keeps 4 layers per
/// tile in fast memory and draws a blank frame when its buffers overflow (RFC 0014 section 2.6); 3
/// leaves the fourth for the edge of a clip.
pub(crate) const MAX_NESTED_TRANSLUCENT_ELEMENTS: u8 = 3;
/// Maximum `for` loop iterations counted across one frame preparation, including iterations whose
/// body renders nothing (RFC 0007 Limits).
pub(crate) const MAX_LOOP_ITERATIONS_PER_FRAME: usize = 100_000;

/// Identity of one rendered interactive occurrence across frames (RFC 0007, RFC 0011).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct OccurrenceId {
    pub(crate) generation: u64,
    pub(crate) owner: InstanceId,
    pub(crate) node: NodeId,
    pub(crate) keys: Box<[LoopKey]>,
}

/// Alias kept for existing button-occurrence references and tests.
#[cfg(test)]
pub(crate) type ButtonOccurrence = OccurrenceId;

/// Focusable element kind in a frame's focus order and hit map (RFC 0011 Focus).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FocusKind {
    Button,
    TextInput,
}

/// Between-frame metadata for one `TextInput` entry in a submitted frame's focus order
/// (RFC 0011 Focus, Editing).
#[derive(Debug, Clone)]
pub(crate) struct FocusTextInput {
    pub(crate) on_change: Option<ActionId>,
    pub(crate) on_submit: Option<ActionId>,
    pub(crate) frame_value: Box<str>,
    pub(crate) content_rect: Rect,
    pub(crate) font_size: f32,
    pub(crate) weight: FontWeight,
}

/// One entry in a submitted frame's paint-order focus sequence (RFC 0011 Focus).
#[derive(Debug, Clone)]
pub(crate) struct FocusEntry {
    pub(crate) occurrence: OccurrenceId,
    pub(crate) kind: FocusKind,
    /// Moved border box of this occurrence in the submitted frame (RFC 0011).
    #[allow(dead_code)]
    pub(crate) rect: Rect,
    pub(crate) action: Option<ActionId>,
    pub(crate) loop_values: Box<[(LoopVarId, Value)]>,
    pub(crate) text_input: Option<FocusTextInput>,
}

/// Active IME preedit text and optional validated cursor byte range within `text` (RFC 0011 IME).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImePreedit {
    pub(crate) text: String,
    pub(crate) cursor: Option<Range<usize>>,
}

/// Open IME composition belonging to a focused `TextInput`'s [`EditState`] (RFC 0011 IME).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompositionState {
    /// Shown preedit, or `None` when the composition is open with an empty preedit.
    pub(crate) preedit: Option<ImePreedit>,
}

/// Focused `TextInput` edit state retained by [`crate::FrameCoordinator`] (RFC 0011 Editing).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EditState {
    pub(crate) text: String,
    pub(crate) caret: usize,
    pub(crate) text_offset: f32,
    pub(crate) composition: Option<CompositionState>,
}

impl EditState {
    pub(crate) fn has_open_composition(&self) -> bool {
        self.composition.is_some()
    }

    pub(crate) fn has_shown_preedit(&self) -> bool {
        self.shown_preedit().is_some()
    }

    pub(crate) fn shown_preedit(&self) -> Option<&ImePreedit> {
        self.composition
            .as_ref()
            .and_then(|comp| comp.preedit.as_ref())
    }
}

/// Map from `ScrollView` occurrence identity to its vertical offset in logical pixels.
///
/// `OccurrenceId` compares and hashes `LoopKey::String` purely by its immutable UTF-8 text; the
/// `AtomicUsize` inside `SharedStr`'s optional retention tracker is never observed by `Hash`/`Eq`.
#[derive(Debug, Default, Clone)]
pub(crate) struct ScrollOffsetMap(HashMap<OccurrenceId, f32>);

impl ScrollOffsetMap {
    pub(crate) fn new() -> Self {
        Self(HashMap::new())
    }

    pub(crate) fn get(&self, occ: &OccurrenceId) -> Option<f32> {
        self.0.get(occ).copied()
    }

    pub(crate) fn insert(&mut self, occ: OccurrenceId, offset: f32) {
        self.0.insert(occ, offset);
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Output of painting a [`PreparedFrame`]: commands, hit targets, the paint-order focus list,
/// committed scroll views and offsets, and any staged focused-input edit state, composition
/// cancellation, and IME cursor area.
pub(crate) struct PaintedFrame {
    pub(crate) display_list: DisplayList,
    pub(crate) hit_buttons: Vec<HitButton>,
    pub(crate) focus_order: Vec<FocusEntry>,
    pub(crate) focused_order_index: Option<usize>,
    pub(crate) staged_edit_state: Option<EditState>,
    pub(crate) staged_cancel_composition: bool,
    pub(crate) staged_cursor_area: Option<Rect>,
    pub(crate) scroll_views: Vec<CommittedScrollView>,
    pub(crate) scroll_offsets: ScrollOffsetMap,
    /// The elements in preorder, or nothing when nobody asked for them.
    pub(crate) nodes: Vec<NodeRecord>,
}

/// One painted element of a frame, kept for [`crate::FrameCoordinator::node_at`].
pub(crate) struct NodeRecord {
    tag: &'static str,
    /// The painted border box, with the scroll shift.
    pub(crate) rect: Rect,
    clips: Option<Arc<[ClipViewport]>>,
    text: Option<Arc<str>>,
    pub(crate) focus_index: Option<usize>,
    children: usize,
    /// The index after the last descendant.
    end: usize,
}

/// Fill in [`NodeRecord::end`]. In reverse preorder, the children of a node are done before it.
fn close_subtrees(nodes: &mut [NodeRecord]) {
    for index in (0..nodes.len()).rev() {
        let mut end = index + 1;
        for _ in 0..nodes[index].children {
            end = nodes[end].end;
        }
        nodes[index].end = end;
    }
}

/// The node at a path of [`PreparedFrame::node_at`] in a preorder list.
pub(crate) fn record_at<'a>(nodes: &'a [NodeRecord], indices: &[usize]) -> Option<&'a NodeRecord> {
    let (&last, parents) = indices.split_last()?;
    // The siblings to search are `first..limit`.
    let (mut first, mut limit) = (0, nodes.len());
    let sibling = |mut at: usize, limit: usize, skip: usize| {
        for _ in 0..skip {
            if at >= limit {
                break;
            }
            at = nodes[at].end;
        }
        (at < limit).then_some(at)
    };
    for &index in parents {
        let at = sibling(first, limit, index)?;
        (first, limit) = (at + 1, nodes[at].end);
    }
    sibling(first, limit, last).map(|at| &nodes[at])
}

/// The path of the node at `target` of a preorder list.
pub(crate) fn path_of(nodes: &[NodeRecord], target: usize) -> Option<Vec<usize>> {
    let mut path = Vec::new();
    let (mut at, mut sibling) = (0, 0);
    while at < nodes.len() {
        if at == target {
            path.push(sibling);
            return Some(path);
        }
        if target < nodes[at].end {
            // Descend.
            path.push(sibling);
            (at, sibling) = (at + 1, 0);
        } else {
            (at, sibling) = (nodes[at].end, sibling + 1);
        }
    }
    None
}

/// Borrowed read-only view of a node of the last submitted frame, for tools.
///
/// Nodes are kept only after [`crate::FrameCoordinator::retain_nodes`].
#[derive(Clone, Copy)]
pub struct CommittedNode<'a> {
    pub(crate) record: &'a NodeRecord,
}

impl<'a> CommittedNode<'a> {
    pub(crate) fn new(record: &'a NodeRecord) -> Self {
        Self { record }
    }

    /// Element name, such as `Button`.
    pub fn tag(&self) -> &'static str {
        self.record.tag
    }

    /// The label, or the value of an input: what [`PreparedNode::label_text`] returns.
    pub fn text(&self) -> Option<&'a str> {
        self.record.text.as_deref()
    }

    /// The painted rectangle inside a window of size `viewport` and inside the rectangle of every
    /// enclosing `ScrollView` and element with `clip`, or `None` when that part is empty. Rounded
    /// corners are not cut off here; see [`clips_contain`](Self::clips_contain).
    pub fn visible_rect(&self, viewport: Size) -> Option<Rect> {
        let window = Rect {
            x: 0.0,
            y: 0.0,
            width: viewport.width,
            height: viewport.height,
        };
        intersect_with_clips(
            intersect_rects(self.record.rect, window),
            self.record.clips.as_deref().unwrap_or(&[]),
        )
    }

    /// Whether the point lies inside every enclosing `ScrollView` viewport and element with
    /// `clip`, with their rounded corners: the test that hit testing uses.
    pub fn clips_contain(&self, x: f32, y: f32) -> bool {
        self.record
            .clips
            .as_deref()
            .is_none_or(|clips| clips.iter().all(|clip| clip.contains(x, y)))
    }
}

/// Logical-pixel outset of the focus ring on every side of the focused border box (RFC 0011).
const FOCUS_RING_OUTSET: f32 = 3.0;
/// Logical-pixel stroke width of the focus ring (RFC 0011).
const FOCUS_RING_STROKE_WIDTH: f32 = 2.0;
/// Logical-pixel vertical margin added above and below a focused element when scrolling it into
/// view, leaving room for the 3 px outset + 2 px stroke focus ring (RFC 0011 ScrollView).
const FOCUS_RING_REVEAL_MARGIN: f32 = 4.0;
/// Logical-pixel width of the `TextInput` caret fill (RFC 0011 Painting).
const CARET_WIDTH: f32 = 2.0;
/// Logical-pixel height of the IME preedit underline fill (RFC 0011 Painting).
const PREEDIT_UNDERLINE_HEIGHT: f32 = 1.0;

/// Clamp a corner radius to half the shortest side of `rect`, matching [`DisplayList::paint_box`].
fn clamp_corner_radius(rect: Rect, radius: f32) -> f32 {
    if !radius.is_finite() || radius <= 0.0 || rect.width <= 0.0 || rect.height <= 0.0 {
        return 0.0;
    }
    let half = rect.width.min(rect.height) * 0.5;
    radius.min(half)
}

/// Rounded viewport of an enclosing `ScrollView` or element with `clip`, used for painting clips
/// and hit testing (RFC 0011, RFC 0014).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ClipViewport {
    pub(crate) rect: Rect,
    pub(crate) radius: f32,
}

impl ClipViewport {
    fn new(rect: Rect, radius: f32) -> Self {
        Self {
            rect,
            radius: clamp_corner_radius(rect, radius),
        }
    }

    /// Half-open hit test inside the rounded viewport rectangle, with corner radius clamped as in painting.
    pub(crate) fn contains(&self, px: f32, py: f32) -> bool {
        if !self.rect.contains(px, py) {
            return false;
        }
        let r = clamp_corner_radius(self.rect, self.radius);
        if r <= 0.0 {
            return true;
        }
        let x0 = f64::from(self.rect.x);
        let y0 = f64::from(self.rect.y);
        let x1 = x0 + f64::from(self.rect.width);
        let y1 = y0 + f64::from(self.rect.height);
        let r = f64::from(r);
        let px = f64::from(px);
        let py = f64::from(py);

        let dx = if px < x0 + r {
            (x0 + r) - px
        } else if px > x1 - r {
            px - (x1 - r)
        } else {
            return true;
        };
        let dy = if py < y0 + r {
            (y0 + r) - py
        } else if py > y1 - r {
            py - (y1 - r)
        } else {
            return true;
        };
        dx * dx + dy * dy <= r * r
    }
}

/// Committed `ScrollView` occurrence, offset, range, on-screen rounded viewport, and enclosing
/// scroll-view index for wheel targeting (RFC 0011 ScrollView).
#[derive(Debug, Clone)]
pub(crate) struct CommittedScrollView {
    pub(crate) occurrence: OccurrenceId,
    pub(crate) offset: f32,
    pub(crate) range: f32,
    pub(crate) viewport: ClipViewport,
    /// The clips in effect around this viewport: the enclosing scroll views and elements with
    /// `clip`.
    pub(crate) clips: Option<Arc<[ClipViewport]>>,
    pub(crate) parent: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct HitButton {
    #[cfg(test)]
    pub(crate) index: usize,
    pub(crate) kind: FocusKind,
    pub(crate) rect: Rect,
    pub(crate) clips: Option<Arc<[ClipViewport]>>,
    pub(crate) owner: InstanceId,
    pub(crate) node: NodeId,
    pub(crate) keys: Box<[LoopKey]>,
    pub(crate) action: Option<ActionId>,
    pub(crate) loop_values: Box<[(LoopVarId, Value)]>,
}

impl HitButton {
    #[cfg(feature = "test-support")]
    pub fn rect(&self) -> Rect {
        self.rect
    }

    pub(crate) fn contains(&self, x: f32, y: f32) -> bool {
        if !self.rect.contains(x, y) {
            return false;
        }
        if let Some(clips) = self.clips.as_deref() {
            clips.iter().all(|clip| clip.contains(x, y))
        } else {
            true
        }
    }

    pub(crate) fn occurrence(&self, generation: u64) -> OccurrenceId {
        OccurrenceId {
            generation,
            owner: self.owner,
            node: self.node,
            keys: self.keys.clone(),
        }
    }
}

pub(crate) fn checked_f32_value(
    tag: &str,
    arg: &str,
    raw: f64,
    range: PixelRange,
) -> Result<f32, String> {
    range
        .check(raw)
        .map_err(|err| format!("element `{tag}` argument `{arg}`: {err}, got `{raw}`"))
}

fn validate_measured_size(element_tag: &str, size: Size) -> Result<Size, String> {
    let max = MAX_LAYOUT_DIM as f32;
    if !size.width.is_finite()
        || !size.height.is_finite()
        || size.width < 0.0
        || size.height < 0.0
        || size.width > max
        || size.height > max
    {
        return Err(format!(
            "element `{element_tag}` produced invalid or out-of-range measured size ({}x{})",
            size.width, size.height
        ));
    }
    Ok(size)
}

fn validate_text_metric(kind: &str, value: f32) -> Result<f32, String> {
    let max = MAX_LAYOUT_DIM as f32;
    if !value.is_finite() || value < 0.0 || value > max {
        return Err(format!(
            "element `TextInput` produced invalid or out-of-range {kind} ({value})"
        ));
    }
    Ok(value)
}

fn validate_text_span(start: f32, end: f32) -> Result<(f32, f32), String> {
    let start = validate_text_metric("line_spans", start)?;
    let end = validate_text_metric("line_spans", end)?;
    if end < start {
        return Err(format!(
            "element `TextInput` produced reversed line_spans interval ({start}..{end})"
        ));
    }
    Ok((start, end))
}

fn intersect_rects(a: Rect, b: Rect) -> Option<Rect> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.width).min(b.x + b.width);
    let y1 = (a.y + a.height).min(b.y + b.height);
    let width = x1 - x0;
    let height = y1 - y0;
    if width > 0.0 && height > 0.0 {
        Some(Rect {
            x: x0,
            y: y0,
            width,
            height,
        })
    } else {
        None
    }
}

fn intersect_with_clips(mut rect: Option<Rect>, clips: &[ClipViewport]) -> Option<Rect> {
    for clip in clips {
        rect = rect.and_then(|r| intersect_rects(r, clip.rect));
    }
    rect
}

fn validate_rect(element_tag: &str, rect: Rect) -> Result<Rect, String> {
    let right = rect.x + rect.width;
    let bottom = rect.y + rect.height;
    if !rect.x.is_finite()
        || !rect.y.is_finite()
        || !rect.width.is_finite()
        || !rect.height.is_finite()
        || !right.is_finite()
        || !bottom.is_finite()
        || rect.width < 0.0
        || rect.height < 0.0
    {
        return Err(format!(
            "element `{element_tag}` produced non-finite or invalid layout rect {rect:?}"
        ));
    }
    Ok(rect)
}

fn validate_scroll_range(element_tag: &str, scroll_height: f32) -> Result<f32, String> {
    if !scroll_height.is_finite() || scroll_height < 0.0 {
        return Err(format!(
            "element `{element_tag}` produced non-finite or invalid scroll range ({scroll_height})"
        ));
    }
    Ok(if scroll_height == 0.0 {
        0.0
    } else {
        scroll_height
    })
}

fn clamp_scroll_offset(offset: f32, range: f32) -> f32 {
    let clamped = if offset.is_finite() {
        offset.clamp(0.0, range)
    } else {
        0.0
    };
    if clamped == 0.0 {
        0.0
    } else {
        clamped
    }
}

/// Maximum distinct positive wrap widths below natural width cached per label occurrence in
/// one frame preparation (RFC 0009 Host measurement contract).
pub(crate) const MAX_MEASURE_WIDTHS_PER_LABEL: usize = 16;

type MeasureTextFn<'a> = dyn FnMut(&str, f32, FontWeight, Option<f32>) -> Size + 'a;

pub(crate) struct LabelMeasureEntry {
    tag: &'static str,
    text: Arc<str>,
    font_size: f32,
    weight: FontWeight,
    natural: Size,
    cached_heights: HashMap<u32, f32>,
}

impl LabelMeasureEntry {
    pub(crate) fn new(
        tag: &'static str,
        text: Arc<str>,
        font_size: f32,
        weight: FontWeight,
        natural: Size,
    ) -> Self {
        Self {
            tag,
            text,
            font_size,
            weight,
            natural,
            cached_heights: HashMap::new(),
        }
    }
}

pub(crate) struct LabelHeightCache {
    labels: Vec<LabelMeasureEntry>,
    first_error: Option<String>,
}

impl LabelHeightCache {
    pub(crate) fn new(labels: Vec<LabelMeasureEntry>) -> Self {
        Self {
            labels,
            first_error: None,
        }
    }

    pub(crate) fn measure_height(
        &mut self,
        id: usize,
        width: f32,
        measure: &mut MeasureTextFn<'_>,
    ) -> f32 {
        let Some(entry) = self.labels.get_mut(id) else {
            if self.first_error.is_none() {
                self.first_error = Some(format!("missing label measurement entry {id}"));
            }
            return 0.0;
        };
        if self.first_error.is_some() {
            return entry.natural.height;
        }
        let key = width.to_bits();
        if let Some(&cached) = entry.cached_heights.get(&key) {
            return cached;
        }
        if entry.cached_heights.len() >= MAX_MEASURE_WIDTHS_PER_LABEL {
            self.first_error = Some(format!(
                "element `{}` exceeded per-frame text width measurement limit ({MAX_MEASURE_WIDTHS_PER_LABEL} distinct widths)",
                entry.tag
            ));
            return entry.natural.height;
        }
        let raw = measure(&entry.text, entry.font_size, entry.weight, Some(width));
        match validate_measured_size(entry.tag, raw) {
            Ok(size) => {
                entry.cached_heights.insert(key, size.height);
                size.height
            }
            Err(err) => {
                self.first_error = Some(err);
                entry.natural.height
            }
        }
    }

    pub(crate) fn finish(self) -> Result<(), String> {
        match self.first_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

/// Concrete border values after resolving any theme token references.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedBorder {
    pub width: f32,
    pub color: Rgba8,
}

/// A gradient with its angle and colors resolved.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedGradient {
    kind: GradientKind,
    colors: [Rgba8; MAX_GRADIENT_COLORS],
    len: u8,
}

impl ResolvedGradient {
    pub const fn kind(&self) -> GradientKind {
        self.kind
    }

    /// The colors from first to last.
    pub fn colors(&self) -> &[Rgba8] {
        &self.colors[..usize::from(self.len)]
    }
}

/// What a background resolves to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ResolvedFill {
    Color(Rgba8),
    Gradient(ResolvedGradient),
}

impl ResolvedFill {
    fn is_opaque(&self) -> bool {
        match self {
            Self::Color(color) => color.0[3] == 255,
            Self::Gradient(gradient) => gradient.colors().iter().all(|color| color.0[3] == 255),
        }
    }

    fn to_box_fill(self) -> BoxFill {
        match self {
            Self::Color(color) => BoxFill::Color(Color::from_rgba8(color.0)),
            Self::Gradient(gradient) => BoxFill::Gradient(Gradient {
                kind: gradient.kind,
                colors: gradient
                    .colors()
                    .iter()
                    .map(|color| Color::from_rgba8(color.0))
                    .collect(),
            }),
        }
    }
}

impl From<Rgba8> for ResolvedFill {
    fn from(color: Rgba8) -> Self {
        Self::Color(color)
    }
}

/// A `shadow` with its numbers and color resolved, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedShadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub color: Rgba8,
}

/// Concrete style values for a rendered element after resolving theme token references against
/// the element's active theme.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedNodeStyle {
    padding_x: Option<NodeLength>,
    padding_y: Option<NodeLength>,
    width: Option<NodeLength>,
    height: Option<NodeLength>,
    bg: Option<ResolvedFill>,
    hover_bg: Option<ResolvedFill>,
    radius: Option<f32>,
    border: Option<ResolvedBorder>,
    size: Option<NodeLength>,
    weight: Option<StyleWeight>,
    color: Option<Rgba8>,
    grow: Option<f32>,
    shrink: Option<f32>,
    min_width: Option<f32>,
    max_width: Option<f32>,
    min_height: Option<f32>,
    max_height: Option<f32>,
    opacity: f32,
    clip: bool,
    shadow: Option<ResolvedShadow>,
}

impl ResolvedNodeStyle {
    pub const fn padding_x(&self) -> Option<NodeLength> {
        self.padding_x
    }

    pub const fn padding_y(&self) -> Option<NodeLength> {
        self.padding_y
    }

    pub const fn width(&self) -> Option<NodeLength> {
        self.width
    }

    pub const fn height(&self) -> Option<NodeLength> {
        self.height
    }

    pub const fn bg(&self) -> Option<ResolvedFill> {
        self.bg
    }

    pub const fn hover_bg(&self) -> Option<ResolvedFill> {
        self.hover_bg
    }

    pub const fn radius(&self) -> Option<f32> {
        self.radius
    }

    pub const fn border(&self) -> Option<ResolvedBorder> {
        self.border
    }

    pub const fn size(&self) -> Option<NodeLength> {
        self.size
    }

    pub const fn weight(&self) -> Option<StyleWeight> {
        self.weight
    }

    pub const fn color(&self) -> Option<Rgba8> {
        self.color
    }

    pub const fn grow(&self) -> Option<f32> {
        self.grow
    }

    pub const fn shrink(&self) -> Option<f32> {
        self.shrink
    }

    pub const fn min_width(&self) -> Option<f32> {
        self.min_width
    }

    pub const fn max_width(&self) -> Option<f32> {
        self.max_width
    }

    pub const fn min_height(&self) -> Option<f32> {
        self.min_height
    }

    pub const fn max_height(&self) -> Option<f32> {
        self.max_height
    }

    /// 1 when no style sets it.
    pub const fn opacity(&self) -> f32 {
        self.opacity
    }

    /// Whether a `Column` or `Row` clips its children.
    pub const fn clip(&self) -> bool {
        self.clip
    }

    /// The shadow as a style sets it, also with a color of alpha 0, which paints nothing.
    pub const fn shadow(&self) -> Option<ResolvedShadow> {
        self.shadow
    }
}

fn resolve_color(value: StyleColor, theme: &ThemeValues) -> Result<Rgba8, String> {
    match value {
        StyleColor::Literal(rgba) => Ok(rgba),
        StyleColor::Token(token) => theme
            .color(token)
            .ok_or_else(|| format!("internal error: non-color theme token `{token}`")),
    }
}

fn resolve_number(value: StyleNumber, theme: &ThemeValues) -> Result<f32, String> {
    match value {
        StyleNumber::Literal(n) => Ok(n),
        StyleNumber::Token(token) => theme
            .number(token)
            .ok_or_else(|| format!("internal error: non-numeric theme token `{token}`")),
    }
}

fn resolve_length(value: NodeLength, theme: &ThemeValues) -> Result<NodeLength, String> {
    match value {
        NodeLength::Px(px) => Ok(NodeLength::Px(px)),
        NodeLength::Token(token) => theme
            .number(token)
            .map(NodeLength::Px)
            .ok_or_else(|| format!("internal error: non-numeric theme token `{token}`")),
        NodeLength::Binding(id) => Ok(NodeLength::Binding(id)),
    }
}

fn resolve_fill(
    fill: Option<StyleFill>,
    theme: &ThemeValues,
) -> Result<Option<ResolvedFill>, String> {
    let gradient = match fill {
        None => return Ok(None),
        Some(StyleFill::Color(color)) => {
            return resolve_color(color, theme).map(|color| Some(ResolvedFill::Color(color)))
        }
        Some(StyleFill::Gradient(gradient)) => gradient,
    };
    let kind = match gradient.kind() {
        StyleGradientKind::Linear { angle } => GradientKind::Linear {
            angle: resolve_number(angle, theme)?,
        },
        StyleGradientKind::Radial => GradientKind::Radial,
    };
    let mut colors = [Rgba8([0; 4]); MAX_GRADIENT_COLORS];
    let mut len = 0;
    for (place, &color) in colors.iter_mut().zip(gradient.colors()) {
        *place = resolve_color(color, theme)?;
        len += 1;
    }
    Ok(Some(ResolvedFill::Gradient(ResolvedGradient {
        kind,
        colors,
        len,
    })))
}

/// Resolve every token reference in `style` against `theme`.
pub(crate) fn resolve_node_style(
    style: NodeStyle,
    theme: &ThemeValues,
) -> Result<ResolvedNodeStyle, String> {
    let border = match style.border() {
        Some(b) => Some(ResolvedBorder {
            width: resolve_number(b.width, theme)?,
            color: resolve_color(b.color, theme)?,
        }),
        None => None,
    };
    Ok(ResolvedNodeStyle {
        padding_x: style
            .padding_x()
            .map(|v| resolve_length(v, theme))
            .transpose()?,
        padding_y: style
            .padding_y()
            .map(|v| resolve_length(v, theme))
            .transpose()?,
        width: style
            .width()
            .map(|v| resolve_length(v, theme))
            .transpose()?,
        height: style
            .height()
            .map(|v| resolve_length(v, theme))
            .transpose()?,
        bg: resolve_fill(style.bg(), theme)?,
        hover_bg: resolve_fill(style.hover_bg(), theme)?,
        radius: style
            .radius()
            .map(|v| resolve_number(v, theme))
            .transpose()?,
        border,
        size: style.size().map(|v| resolve_length(v, theme)).transpose()?,
        weight: style.weight(),
        color: style.color().map(|v| resolve_color(v, theme)).transpose()?,
        grow: style.grow().map(|v| resolve_number(v, theme)).transpose()?,
        shrink: style
            .shrink()
            .map(|v| resolve_number(v, theme))
            .transpose()?,
        min_width: style
            .min_width()
            .map(|v| resolve_number(v, theme))
            .transpose()?,
        max_width: style
            .max_width()
            .map(|v| resolve_number(v, theme))
            .transpose()?,
        min_height: style
            .min_height()
            .map(|v| resolve_number(v, theme))
            .transpose()?,
        max_height: style
            .max_height()
            .map(|v| resolve_number(v, theme))
            .transpose()?,
        opacity: style
            .opacity()
            .map(|v| resolve_number(v, theme))
            .transpose()?
            .unwrap_or(1.0),
        clip: style.clip().unwrap_or(false),
        shadow: match style.shadow() {
            Some(shadow) => Some(ResolvedShadow {
                x: resolve_number(shadow.x, theme)?,
                y: resolve_number(shadow.y, theme)?,
                blur: resolve_number(shadow.blur, theme)?,
                color: resolve_color(shadow.color, theme)?,
            }),
            None => None,
        },
    })
}

pub(crate) struct PreparedScrollView {
    owner: InstanceId,
    keys: Box<[LoopKey]>,
}

pub(crate) struct RenderElement {
    tag: &'static str,
    scroll_view: Option<PreparedScrollView>,
    component_id: ComponentId,
    node_id: NodeId,
    theme: Option<ThemeIdentity>,
    theme_values: ThemeValues,
    style: ResolvedNodeStyle,
    unresolved_style: NodeStyle,
    style_selections: Box<[StyleBranchSelection]>,
    padding: (f32, f32),
    content: RenderContent,
}

pub(crate) struct PreparedButton {
    index: usize,
    owner: InstanceId,
    keys: Box<[LoopKey]>,
    action: Option<ActionId>,
    loop_values: Box<[(LoopVarId, Value)]>,
}

pub(crate) struct PreparedTextInput {
    index: usize,
    owner: InstanceId,
    keys: Box<[LoopKey]>,
    on_change: Option<ActionId>,
    on_submit: Option<ActionId>,
    loop_values: Box<[(LoopVarId, Value)]>,
}

pub(crate) enum RenderContent {
    Children(Vec<RenderElement>),
    Label {
        text: Arc<str>,
        font_size: f32,
        weight: FontWeight,
        button: Option<PreparedButton>,
    },
    TextInput {
        value: Arc<str>,
        displayed: Arc<str>,
        showing_placeholder: bool,
        font_size: f32,
        weight: FontWeight,
        input: PreparedTextInput,
    },
}

fn is_displayed_line_break(ch: char) -> bool {
    matches!(
        ch,
        '\u{000A}'..='\u{000D}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

fn normalized_line_len(text: &str) -> (usize, bool) {
    let mut len = 0usize;
    let mut has_break = false;
    for ch in text.chars() {
        if is_displayed_line_break(ch) {
            len += 1;
            has_break = true;
        } else {
            len += ch.len_utf8();
        }
    }
    (len, has_break)
}

fn normalize_displayed_line(text: Arc<str>, normalized_len: usize, has_break: bool) -> Arc<str> {
    if !has_break {
        return text;
    }
    let mut out = String::with_capacity(normalized_len);
    for ch in text.chars() {
        if is_displayed_line_break(ch) {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    debug_assert_eq!(out.len(), normalized_len);
    Arc::from(out)
}

fn push_normalized_line(out: &mut String, src: &str) {
    for ch in src.chars() {
        if is_displayed_line_break(ch) {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
}

/// Build the normalized displayed line for a focused `TextInput` with a shown IME preedit,
/// returning `(displayed_line, preedit_byte_range, preedit_cursor_start_byte)` mapped via
/// Unicode scalar positions (RFC 0011 Positions).
fn build_preedit_displayed_line(
    edit_text: &str,
    caret_scalar: usize,
    preedit: &ImePreedit,
    combined_norm_len: usize,
) -> (Arc<str>, Range<usize>, Option<usize>) {
    let caret_byte = scalar_to_byte(edit_text, caret_scalar);
    let mut out = String::with_capacity(combined_norm_len);
    push_normalized_line(&mut out, &edit_text[..caret_byte]);
    let preedit_start = out.len();
    let cursor_start = match preedit.cursor.as_ref() {
        Some(range)
            if range.start <= range.end
                && range.end <= preedit.text.len()
                && preedit.text.is_char_boundary(range.start)
                && preedit.text.is_char_boundary(range.end) =>
        {
            push_normalized_line(&mut out, &preedit.text[..range.start]);
            let start_byte = out.len();
            push_normalized_line(&mut out, &preedit.text[range.start..]);
            Some(start_byte)
        }
        _ => {
            push_normalized_line(&mut out, &preedit.text);
            None
        }
    };
    let preedit_end = out.len();
    push_normalized_line(&mut out, &edit_text[caret_byte..]);
    debug_assert_eq!(out.len(), combined_norm_len);
    (Arc::from(out), preedit_start..preedit_end, cursor_start)
}

/// Normalize mandatory line breaks in `text` to ASCII spaces without allocating when none occur.
pub(crate) fn normalize_displayed_line_borrowed(text: &str) -> Cow<'_, str> {
    let (norm_len, has_break) = normalized_line_len(text);
    if !has_break {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(norm_len);
    for ch in text.chars() {
        if is_displayed_line_break(ch) {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    debug_assert_eq!(out.len(), norm_len);
    Cow::Owned(out)
}

impl RenderElement {
    fn is_scroll_view(&self) -> bool {
        self.scroll_view.is_some()
    }

    fn content_rect(&self, rect: Rect) -> Rect {
        rect.inset(self.padding.0, self.padding.1)
    }

    fn is_button(&self) -> bool {
        matches!(
            self.content,
            RenderContent::Label {
                button: Some(_),
                ..
            }
        )
    }

    fn is_text_input(&self) -> bool {
        matches!(self.content, RenderContent::TextInput { .. })
    }

    fn radius(&self) -> f32 {
        self.style.radius().unwrap_or_else(|| {
            if self.is_button() || self.is_text_input() {
                self.theme_values.button_radius
            } else {
                0.0
            }
        })
    }

    fn border(&self) -> Option<(f32, Rgba8)> {
        self.style.border().map(|b| (b.width, b.color)).or_else(|| {
            self.is_text_input()
                .then_some((1.0, self.theme_values.border))
        })
    }

    fn label_color(&self) -> Option<Rgba8> {
        match &self.content {
            RenderContent::Label { .. } | RenderContent::TextInput { .. } => {
                Some(self.style.color().unwrap_or(self.theme_values.text))
            }
            RenderContent::Children(_) => None,
        }
    }

    /// Whether the element cuts its children to its border box.
    fn clips_children(&self) -> bool {
        self.is_scroll_view() || self.style.clip()
    }

    fn background(
        &self,
        hovered_button: Option<usize>,
        pressed_button: Option<usize>,
    ) -> Option<ResolvedFill> {
        match &self.content {
            RenderContent::Label {
                button: Some(btn), ..
            } => {
                let hovered = hovered_button == Some(btn.index);
                let default_bg = if hovered && pressed_button == Some(btn.index) {
                    self.theme_values.button_pressed_bg
                } else if hovered {
                    self.theme_values.button_hover_bg
                } else {
                    self.theme_values.button_bg
                };
                self.style
                    .hover_bg()
                    .filter(|_| hovered)
                    .or(self.style.bg())
                    .or(Some(ResolvedFill::Color(default_bg)))
            }
            RenderContent::TextInput { .. } => self
                .style
                .bg()
                .or(Some(ResolvedFill::Color(self.theme_values.surface))),
            _ => self.style.bg(),
        }
    }
}

fn charge_frame_text_bytes(
    used_bytes: &mut usize,
    element_tag: &str,
    text_bytes: usize,
    max_frame_text_bytes: usize,
) -> Result<(), String> {
    let next = used_bytes.checked_add(text_bytes).ok_or_else(|| {
        format!(
            "element `{element_tag}` exceeded per-frame text presentation budget ({max_frame_text_bytes} bytes)"
        )
    })?;
    if next > max_frame_text_bytes {
        return Err(format!(
            "element `{element_tag}` exceeded per-frame text presentation budget ({max_frame_text_bytes} bytes)"
        ));
    }
    *used_bytes = next;
    Ok(())
}

fn replace_frame_text_bytes(
    used_bytes: &mut usize,
    element_tag: &str,
    previous_bytes: usize,
    replacement_bytes: usize,
    max_frame_text_bytes: usize,
) -> Result<(), String> {
    let base = used_bytes.saturating_sub(previous_bytes);
    let next = base.checked_add(replacement_bytes).ok_or_else(|| {
        format!(
            "element `{element_tag}` exceeded per-frame text presentation budget ({max_frame_text_bytes} bytes)"
        )
    })?;
    if next > max_frame_text_bytes {
        return Err(format!(
            "element `{element_tag}` exceeded per-frame text presentation budget ({max_frame_text_bytes} bytes)"
        ));
    }
    *used_bytes = next;
    Ok(())
}

/// Headless-testable frame builder that turns a live `.wf` component into a
/// `DisplayList` + hit-testable buttons using any text measurement function.
#[cfg(any(test, feature = "test-support"))]
pub fn build_frame<M>(
    component: &mut LiveComponent,
    viewport: Size,
    hovered_button: Option<usize>,
    pressed_button: Option<usize>,
    measure_text: M,
) -> Result<(DisplayList, Vec<HitButton>), String>
where
    M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
{
    build_frame_with_text_budget(
        component,
        viewport,
        hovered_button,
        pressed_button,
        DEFAULT_MAX_FRAME_TEXT_BYTES,
        measure_text,
    )
}

/// Opaque prepared frame ready for inspection or painting.
pub struct PreparedFrame {
    elements: Vec<RenderElement>,
    spec: LayoutNodeSpec,
    layout: LayoutNodeResult,
    window_theme: Option<ThemeIdentity>,
    window_background: Rgba8,
    text_bytes: usize,
    text_limit: usize,
    /// Whether painting records the elements in [`PaintedFrame::nodes`].
    pub(crate) retain_nodes: bool,
}

/// Plain-rectangle clip accumulated from enclosing `ScrollView` viewports and elements with `clip`
/// for a [`PreparedNode`].
#[derive(Clone, Copy)]
enum NodeClip {
    Unclipped,
    Rect(Rect),
    Empty,
    Invalid(&'static str, Rect),
}

/// Borrowed read-only view of a node inside a [`PreparedFrame`].
#[derive(Clone, Copy)]
pub struct PreparedNode<'a> {
    element: &'a RenderElement,
    spec: &'a LayoutNodeSpec,
    layout: &'a LayoutNodeResult,
    clip: NodeClip,
}

impl PreparedFrame {
    /// Resolved window background color (`window_bg` of the root instance's active theme).
    pub fn window_background(&self) -> Rgba8 {
        self.window_background
    }

    /// Active theme of the root instance, or `None` for the built-in theme.
    pub fn window_theme(&self) -> Option<&ThemeIdentity> {
        self.window_theme.as_ref()
    }

    pub fn roots(&self) -> impl ExactSizeIterator<Item = PreparedNode<'_>> {
        self.elements
            .iter()
            .zip(&self.spec.children)
            .zip(&self.layout.children)
            .map(|((element, spec), layout)| PreparedNode {
                element,
                spec,
                layout,
                clip: NodeClip::Unclipped,
            })
    }

    pub fn node_at(&self, indices: &[usize]) -> Option<PreparedNode<'_>> {
        let (&first, rest) = indices.split_first()?;
        let mut node = PreparedNode {
            element: self.elements.get(first)?,
            spec: self.spec.children.get(first)?,
            layout: self.layout.children.get(first)?,
            clip: NodeClip::Unclipped,
        };
        for &i in rest {
            node = node.child(i)?;
        }
        Some(node)
    }

    pub(crate) fn target_occurrence_at(
        &self,
        x: f32,
        y: f32,
        generation: u64,
    ) -> Option<(usize, OccurrenceId)> {
        let mut stack: Vec<(&[RenderElement], &[LayoutNodeResult])> =
            vec![(&self.elements, &self.layout.children)];
        while let Some((elements, layouts)) = stack.pop() {
            // Walk in reverse paint order by pushing earlier siblings first so the top-most
            // sibling (last in paint order) is popped first.
            let Some((last_elem, rest_elems)) = elements.split_last() else {
                continue;
            };
            let Some((last_layout, rest_layouts)) = layouts.split_last() else {
                continue;
            };
            if !rest_elems.is_empty() {
                stack.push((rest_elems, rest_layouts));
            }
            match &last_elem.content {
                RenderContent::Children(children) => {
                    if !children.is_empty() {
                        if last_elem.clips_children()
                            && !ClipViewport::new(last_layout.rect, last_elem.radius())
                                .contains(x, y)
                        {
                            continue;
                        }
                        stack.push((children, &last_layout.children));
                    }
                }
                RenderContent::Label {
                    button: Some(btn), ..
                } if last_layout.rect.contains(x, y) => {
                    return Some((
                        btn.index,
                        OccurrenceId {
                            generation,
                            owner: btn.owner,
                            node: last_elem.node_id,
                            keys: btn.keys.clone(),
                        },
                    ));
                }
                RenderContent::TextInput { input, .. } if last_layout.rect.contains(x, y) => {
                    return Some((
                        input.index,
                        OccurrenceId {
                            generation,
                            owner: input.owner,
                            node: last_elem.node_id,
                            keys: input.keys.clone(),
                        },
                    ));
                }
                _ => {}
            }
        }
        None
    }

    pub(crate) fn index_of_occurrence(
        &self,
        generation: u64,
        target: &OccurrenceId,
    ) -> Option<usize> {
        if target.generation != generation {
            return None;
        }
        let mut stack: Vec<&[RenderElement]> = vec![&self.elements];
        while let Some(elements) = stack.pop() {
            for elem in elements {
                match &elem.content {
                    RenderContent::Children(children) => {
                        if !children.is_empty() {
                            stack.push(children);
                        }
                    }
                    RenderContent::Label {
                        button: Some(btn), ..
                    } if btn.owner == target.owner
                        && elem.node_id == target.node
                        && btn.keys == target.keys =>
                    {
                        return Some(btn.index);
                    }
                    RenderContent::TextInput { input, .. }
                        if input.owner == target.owner
                            && elem.node_id == target.node
                            && input.keys == target.keys =>
                    {
                        return Some(input.index);
                    }
                    _ => {}
                }
            }
        }
        None
    }

    #[cfg(test)]
    pub(crate) fn set_root_scroll_height_for_test(&mut self, index: usize, scroll_height: f32) {
        self.layout.children[index].scroll_height = scroll_height;
    }

    fn compute_scroll_into_view_overrides(
        &self,
        generation: u64,
        target_index: usize,
        committed_scroll_offsets: &ScrollOffsetMap,
        overrides: &mut ScrollOffsetMap,
    ) -> Result<(), String> {
        let mut stack: Vec<(&RenderElement, &LayoutNodeResult)> = self
            .elements
            .iter()
            .zip(&self.layout.children)
            .rev()
            .collect();
        let mut ancestors: Vec<(&RenderElement, &PreparedScrollView, &LayoutNodeResult)> =
            Vec::new();
        let mut pop_ancestors_at: Vec<usize> = Vec::new();
        let mut target_rect: Option<Rect> = None;

        loop {
            while pop_ancestors_at.last().copied() == Some(stack.len()) {
                pop_ancestors_at.pop();
                ancestors.pop();
            }
            let Some((elem, layout)) = stack.pop() else {
                break;
            };
            match &elem.content {
                RenderContent::Children(children) => {
                    if let Some(sv) = elem.scroll_view.as_ref() {
                        ancestors.push((elem, sv, layout));
                        pop_ancestors_at.push(stack.len());
                    }
                    stack.extend(children.iter().zip(&layout.children).rev());
                }
                RenderContent::Label {
                    button: Some(btn), ..
                } if btn.index == target_index => {
                    target_rect = Some(validate_rect(elem.tag, layout.rect)?);
                    break;
                }
                RenderContent::TextInput { input, .. } if input.index == target_index => {
                    target_rect = Some(validate_rect(elem.tag, layout.rect)?);
                    break;
                }
                _ => {}
            }
        }

        let Some(rect) = target_rect else {
            return Ok(());
        };
        if ancestors.is_empty() {
            return Ok(());
        }

        let t_top = rect.y - FOCUS_RING_REVEAL_MARGIN;
        let t_bot = rect.y + rect.height + FOCUS_RING_REVEAL_MARGIN;
        let mut inner_shift = 0.0_f32;

        for &(elem, sv, layout) in ancestors.iter().rev() {
            let vp_rect = validate_rect(elem.tag, layout.rect)?;
            let range = validate_scroll_range(elem.tag, layout.scroll_height)?;
            let occ = OccurrenceId {
                generation,
                owner: sv.owner,
                node: elem.node_id,
                keys: sv.keys.clone(),
            };
            let prev =
                clamp_scroll_offset(committed_scroll_offsets.get(&occ).unwrap_or(0.0), range);

            let box_top = (t_top - inner_shift) - vp_rect.y;
            let box_bot = (t_bot - inner_shift) - vp_rect.y;
            let box_height = box_bot - box_top;
            let vp_height = vp_rect.height;

            let desired = if box_height > vp_height || box_top < prev {
                box_top
            } else if box_bot > prev + vp_height {
                box_bot - vp_height
            } else {
                prev
            };
            let next = if desired.is_finite() {
                clamp_scroll_offset(desired, range)
            } else {
                prev
            };
            overrides.insert(occ, next);
            inner_shift += next.round();
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint(
        self,
        generation: u64,
        hovered_button: Option<usize>,
        pressed_button: Option<usize>,
        focused_target: Option<usize>,
        focused_edit: Option<&EditState>,
        committed_scroll_offsets: &ScrollOffsetMap,
        scroll_into_view: Option<usize>,
        text_query: &mut dyn TextQuery,
    ) -> Result<PaintedFrame, String> {
        let mut scroll_overrides = ScrollOffsetMap::new();
        if let Some(target_index) = scroll_into_view {
            self.compute_scroll_into_view_overrides(
                generation,
                target_index,
                committed_scroll_offsets,
                &mut scroll_overrides,
            )?;
        }
        let mut paint_state = PaintState {
            display_list: DisplayList::new(),
            hit_buttons: Vec::new(),
            focus_order: Vec::new(),
            focused_order_index: None,
            staged_edit_state: None,
            staged_cancel_composition: false,
            staged_cursor_area: None,
            clip_stack: Vec::new(),
            current_clips: None,
            scroll_parent_stack: Vec::new(),
            scroll_shift_stack: Vec::new(),
            scroll_views: Vec::new(),
            scroll_offsets: ScrollOffsetMap::new(),
            text_bytes: self.text_bytes,
            text_limit: self.text_limit,
            nodes: self.retain_nodes.then(Vec::new),
        };
        let mut stack: Vec<(RenderElement, &LayoutNodeResult)> = self
            .elements
            .into_iter()
            .zip(&self.layout.children)
            .rev()
            .collect();
        let mut ends: Vec<SubtreeEnd> = Vec::new();
        loop {
            while let Some(end) = ends.pop_if(|end| end.at == stack.len()) {
                paint_state.end_subtree(end.kind);
            }
            let Some((elem, layout)) = stack.pop() else {
                break;
            };
            emit_element(
                elem,
                layout,
                generation,
                hovered_button,
                pressed_button,
                focused_target,
                focused_edit,
                committed_scroll_offsets,
                &scroll_overrides,
                text_query,
                &mut paint_state,
                &mut stack,
                &mut ends,
            )?;
        }
        let mut nodes = paint_state.nodes.unwrap_or_default();
        close_subtrees(&mut nodes);
        Ok(PaintedFrame {
            nodes,
            display_list: paint_state.display_list,
            hit_buttons: paint_state.hit_buttons,
            focus_order: paint_state.focus_order,
            focused_order_index: paint_state.focused_order_index,
            staged_edit_state: paint_state.staged_edit_state,
            staged_cancel_composition: paint_state.staged_cancel_composition,
            staged_cursor_area: paint_state.staged_cursor_area,
            scroll_views: paint_state.scroll_views,
            scroll_offsets: paint_state.scroll_offsets,
        })
    }
}

impl<'a> PreparedNode<'a> {
    fn child_clip(&self) -> NodeClip {
        if !self.element.clips_children() {
            return self.clip;
        }
        let Ok(viewport) = validate_rect(self.element.tag, self.layout.rect) else {
            return match self.clip {
                NodeClip::Invalid(tag, bad) => NodeClip::Invalid(tag, bad),
                _ => NodeClip::Invalid(self.element.tag, self.layout.rect),
            };
        };
        match self.clip {
            NodeClip::Unclipped => {
                if viewport.width > 0.0 && viewport.height > 0.0 {
                    NodeClip::Rect(viewport)
                } else {
                    NodeClip::Empty
                }
            }
            NodeClip::Rect(prev) => {
                intersect_rects(prev, viewport).map_or(NodeClip::Empty, NodeClip::Rect)
            }
            NodeClip::Empty => NodeClip::Empty,
            NodeClip::Invalid(tag, bad) => NodeClip::Invalid(tag, bad),
        }
    }

    fn child(&self, index: usize) -> Option<PreparedNode<'a>> {
        let elems = match &self.element.content {
            RenderContent::Children(nodes) => nodes,
            RenderContent::Label { .. } | RenderContent::TextInput { .. } => return None,
        };
        Some(PreparedNode {
            element: elems.get(index)?,
            spec: self.spec.children.get(index)?,
            layout: self.layout.children.get(index)?,
            clip: self.child_clip(),
        })
    }

    pub fn children(&self) -> impl ExactSizeIterator<Item = PreparedNode<'a>> {
        let elems: &'a [RenderElement] = match &self.element.content {
            RenderContent::Children(nodes) => nodes,
            RenderContent::Label { .. } | RenderContent::TextInput { .. } => &[],
        };
        let child_clip = self.child_clip();
        elems
            .iter()
            .zip(&self.spec.children)
            .zip(&self.layout.children)
            .map(move |((element, spec), layout)| PreparedNode {
                element,
                spec,
                layout,
                clip: child_clip,
            })
    }

    pub fn tag(&self) -> &'static str {
        self.element.tag
    }

    /// Defining component of the lexical owner whose view contains this element.
    pub fn component_id(&self) -> ComponentId {
        self.element.component_id
    }

    /// View node id of this element within [`Self::component_id`].
    pub fn node_id(&self) -> NodeId {
        self.element.node_id
    }

    pub fn is_text_input(&self) -> bool {
        self.element.is_text_input()
    }

    pub fn label_text(&self) -> Option<&'a str> {
        match &self.element.content {
            RenderContent::Label { text, .. } => Some(text.as_ref()),
            RenderContent::TextInput { value, .. } => Some(value.as_ref()),
            RenderContent::Children(_) => None,
        }
    }

    pub fn font_size(&self) -> Option<f32> {
        match &self.element.content {
            RenderContent::Label { font_size, .. } | RenderContent::TextInput { font_size, .. } => {
                Some(*font_size)
            }
            RenderContent::Children(_) => None,
        }
    }

    pub fn font_weight(&self) -> Option<FontWeight> {
        match &self.element.content {
            RenderContent::Label { weight, .. } | RenderContent::TextInput { weight, .. } => {
                Some(*weight)
            }
            RenderContent::Children(_) => None,
        }
    }

    pub fn label_color(&self) -> Option<Rgba8> {
        self.element.label_color()
    }

    /// Active theme of this element, or `None` for the built-in theme.
    pub fn theme(&self) -> Option<&'a ThemeIdentity> {
        self.element.theme.as_ref()
    }

    /// Effective corner radius of this element, including the active theme's `button_radius`
    /// default for unstyled buttons and text inputs.
    pub fn radius(&self) -> f32 {
        self.element.radius()
    }

    pub fn button_index(&self) -> Option<usize> {
        match &self.element.content {
            RenderContent::Label { button, .. } => button.as_ref().map(|b| b.index),
            RenderContent::Children(_) | RenderContent::TextInput { .. } => None,
        }
    }

    pub fn style(&self) -> ResolvedNodeStyle {
        self.element.style
    }

    /// Unresolved IR style of this element, preserving theme token references before resolution.
    pub fn unresolved_style(&self) -> NodeStyle {
        self.element.unresolved_style
    }

    /// Selected branch for each conditional `.use(...)` layer on this element, in source order.
    pub fn style_selections(&self) -> &'a [StyleBranchSelection] {
        &self.element.style_selections
    }

    pub fn padding(&self) -> (f32, f32) {
        self.element.padding
    }

    pub fn requested_width(&self) -> Option<f32> {
        self.spec.style.width
    }

    pub fn requested_height(&self) -> Option<f32> {
        self.spec.style.height
    }

    pub fn grow(&self) -> f32 {
        self.spec.style.grow
    }

    pub fn shrink(&self) -> f32 {
        self.spec.style.shrink
    }

    pub fn min_width(&self) -> Option<f32> {
        self.spec.style.min_width
    }

    pub fn max_width(&self) -> Option<f32> {
        self.spec.style.max_width
    }

    pub fn min_height(&self) -> Option<f32> {
        self.spec.style.min_height
    }

    pub fn max_height(&self) -> Option<f32> {
        self.spec.style.max_height
    }

    pub fn validated_rect(&self) -> Result<Rect, String> {
        validate_rect(self.element.tag, self.layout.rect)
    }

    pub fn content_rect(&self) -> Result<Rect, String> {
        self.validated_rect()
            .map(|rect| self.element.content_rect(rect))
    }

    /// Plain-rectangle hit rect for interactive nodes (`Button` and `TextInput`), intersected
    /// with the viewports of all enclosing `ScrollView`s and elements with `clip`. Returns
    /// `Ok(None)` for non-interactive nodes or when the intersection is empty (RFC 0011 Snapshot).
    pub fn hit_rect(&self) -> Result<Option<Rect>, String> {
        if !(self.button_index().is_some() || self.is_text_input()) {
            return Ok(None);
        }
        let rect = self.validated_rect()?;
        match self.clip {
            NodeClip::Unclipped => Ok(Some(rect)),
            NodeClip::Rect(clip) => Ok(intersect_rects(rect, clip)),
            NodeClip::Empty => Ok(None),
            NodeClip::Invalid(tag, bad) => {
                validate_rect(tag, bad)?;
                Ok(None)
            }
        }
    }

    /// Rounded Taffy `Layout::scroll_height()` for `ScrollView` nodes, or `0.0` for other nodes.
    pub fn scroll_height(&self) -> f32 {
        self.layout.scroll_height
    }

    pub fn background(&self) -> Option<ResolvedFill> {
        self.element.background(None, None)
    }

    pub fn hover_background(&self) -> Option<ResolvedFill> {
        self.button_index()
            .and_then(|index| self.element.background(Some(index), None))
    }
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn build_frame_with_text_budget<M>(
    component: &mut LiveComponent,
    viewport: Size,
    hovered_button: Option<usize>,
    pressed_button: Option<usize>,
    max_frame_text_bytes: usize,
    measure_text: M,
) -> Result<(DisplayList, Vec<HitButton>), String>
where
    M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
{
    let frame = prepare_frame(component, viewport, max_frame_text_bytes, measure_text)?;
    let empty_offsets = ScrollOffsetMap::new();
    match frame.paint(
        0,
        hovered_button,
        pressed_button,
        None,
        None,
        &empty_offsets,
        None,
        &mut EmptyTextQuery,
    ) {
        Ok(painted) => {
            let _ = component.commit_preparation();
            Ok((painted.display_list, painted.hit_buttons))
        }
        Err(err) => {
            component.abandon_preparation();
            Err(err)
        }
    }
}

/// An engine stage of a frame (RFC 0013 Stages). The engine reads no clock: it only tells the
/// redraw host when a stage begins, see [`crate::RedrawHost::stage_started`].
///
/// Text measurement is no engine stage: every text call goes through the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameStage {
    /// Reload migration, evaluation, the instance tree and the element tree.
    Prepare,
    /// Flexbox computation.
    Layout,
    /// Everything from the end of layout to the finished paint list, including hover lookup, the
    /// hit map and the focus order.
    Paint,
}

/// What frame preparation needs from its host: text measurement and the stage notices.
///
/// A measurement closure is a host that ignores the notices.
pub(crate) trait PrepareHost {
    fn measure_text(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        max_width: Option<f32>,
    ) -> Size;

    fn stage_started(&mut self, _stage: FrameStage) {}
}

impl<M> PrepareHost for M
where
    M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
{
    fn measure_text(
        &mut self,
        text: &str,
        font_size: f32,
        weight: FontWeight,
        max_width: Option<f32>,
    ) -> Size {
        self(text, font_size, weight, max_width)
    }
}

pub fn prepare_frame<M>(
    component: &mut LiveComponent,
    viewport: Size,
    max_frame_text_bytes: usize,
    mut measure_text: M,
) -> Result<PreparedFrame, String>
where
    M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
{
    prepare_frame_dyn(
        component,
        viewport,
        max_frame_text_bytes,
        &mut measure_text,
        None,
    )
}

pub(crate) fn prepare_frame_dyn(
    component: &mut LiveComponent,
    viewport: Size,
    max_frame_text_bytes: usize,
    host: &mut dyn PrepareHost,
    migration: Option<&mut MigrationContext<'_>>,
) -> Result<PreparedFrame, String> {
    component.open_preparation();
    let result = (|| -> Result<PreparedFrame, String> {
        if !viewport.width.is_finite()
            || !viewport.height.is_finite()
            || viewport.width < 0.0
            || viewport.height < 0.0
        {
            return Err(format!(
                "invalid viewport size ({}x{})",
                viewport.width, viewport.height
            ));
        }

        let program = Arc::clone(&component.program);
        let (window_theme, root_theme_values) = component.active_theme(InstanceId::ROOT)?;
        let window_background = root_theme_values.window_bg;
        let mut active_themes = HashMap::new();
        active_themes.insert(InstanceId::ROOT, (window_theme.clone(), root_theme_values));
        let mut measure = |text: &str, size: f32, weight: FontWeight, max_width: Option<f32>| {
            host.measure_text(text, size, weight, max_width)
        };
        let mut builder = FrameBuilder {
            live: component,
            migration,
            call_envs: HashMap::new(),
            active_themes,
            next_button: 0,
            element_count: 0,
            loop_iterations: 0,
            text_bytes: 0,
            text_limit: max_frame_text_bytes,
            labels: Vec::new(),
            measure: &mut measure,
        };
        let (root_children_specs, root_children_elems) = builder.build(&program)?;
        let text_bytes = builder.text_bytes;
        let text_limit = builder.text_limit;
        let mut height_cache = LabelHeightCache::new(builder.labels);

        let viewport_spec = LayoutNodeSpec {
            style: LayoutStyle {
                direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                fill_width: true,
                fill_height: true,
                ..Default::default()
            },
            leaf: LeafContent::None,
            children: root_children_specs,
        };

        host.stage_started(FrameStage::Layout);
        let mut measure = |text: &str, size: f32, weight: FontWeight, max_width: Option<f32>| {
            host.measure_text(text, size, weight, max_width)
        };
        let layout_result = compute_layout(&viewport_spec, viewport, |id, width| {
            height_cache.measure_height(id, width, &mut measure)
        })?;
        height_cache.finish()?;
        host.stage_started(FrameStage::Paint);

        Ok(PreparedFrame {
            retain_nodes: false,
            elements: root_children_elems,
            spec: viewport_spec,
            layout: layout_result,
            window_theme,
            window_background,
            text_bytes,
            text_limit,
        })
    })();
    if result.is_err() {
        component.abandon_preparation();
    }
    result
}

#[derive(Clone, Copy)]
enum NodeSlice {
    ViewRoots(ComponentId),
    ElementChildren(ComponentId, NodeId),
    CallDefaultSlot(ComponentId, NodeId),
    CallNamedSlot(ComponentId, NodeId, usize),
    IfBranch(ComponentId, NodeId, usize),
    IfElse(ComponentId, NodeId),
    ForBody(ComponentId, NodeId),
}

impl NodeSlice {
    fn resolve(self, program: &ExecutableProgram) -> &[NodeId] {
        match self {
            Self::ViewRoots(cid) => program.component(cid).view_roots(),
            Self::ElementChildren(cid, nid) => program
                .component(cid)
                .node(nid)
                .as_element()
                .map_or(&[], ElementViewNode::children),
            Self::CallDefaultSlot(cid, nid) => program
                .component(cid)
                .node(nid)
                .as_call()
                .map_or(&[], CallViewNode::default_content),
            Self::CallNamedSlot(cid, nid, idx) => program
                .component(cid)
                .node(nid)
                .as_call()
                .and_then(|c| c.named_slots().get(idx))
                .map_or(&[], |s| s.nodes()),
            Self::IfBranch(cid, nid, branch_idx) => program
                .component(cid)
                .node(nid)
                .as_if()
                .and_then(|n| n.branches().get(branch_idx))
                .map_or(&[], |b| b.nodes()),
            Self::IfElse(cid, nid) => program
                .component(cid)
                .node(nid)
                .as_if()
                .map_or(&[], |n| n.else_nodes()),
            Self::ForBody(cid, nid) => program
                .component(cid)
                .node(nid)
                .as_for()
                .map_or(&[], |n| n.body()),
        }
    }
}

struct ContainerFrame {
    tag: &'static str,
    scroll_view: Option<PreparedScrollView>,
    component_id: ComponentId,
    node_id: NodeId,
    theme: Option<ThemeIdentity>,
    theme_values: ThemeValues,
    style: ResolvedNodeStyle,
    unresolved_style: NodeStyle,
    style_selections: Box<[StyleBranchSelection]>,
    padding: (f32, f32),
    layout_style: LayoutStyle,
    /// The elements with an opacity above 0 and below 1 on the path from the root, itself included.
    translucent: u8,
    child_layouts: Vec<LayoutNodeSpec>,
    child_elements: Vec<RenderElement>,
}

enum WalkFrame {
    Nodes {
        owner: InstanceId,
        rendering: InstanceId,
        env: LoopEnv,
        slice: NodeSlice,
        next: usize,
    },
    ForLoop {
        owner: InstanceId,
        rendering: InstanceId,
        owner_comp_id: ComponentId,
        node_id: NodeId,
        parent_env: LoopEnv,
        list: Compound,
        next_index: usize,
        seen_keys: HashSet<LoopKey>,
    },
    FinishInstance(InstanceId),
    FinishContainer,
}

struct FrameBuilder<'a, 'm> {
    live: &'a mut LiveComponent,
    migration: Option<&'a mut MigrationContext<'m>>,
    /// Providing call's loop environment for each child instance reached in this frame, used when
    /// that child's outlets render slot content and dropped as soon as `build` finishes.
    call_envs: HashMap<InstanceId, LoopEnv>,
    /// Per-frame active theme cache keyed by rendering instance id.
    active_themes: HashMap<InstanceId, (Option<ThemeIdentity>, ThemeValues)>,
    next_button: usize,
    element_count: usize,
    loop_iterations: usize,
    text_bytes: usize,
    text_limit: usize,
    labels: Vec<LabelMeasureEntry>,
    measure: &'a mut MeasureTextFn<'a>,
}

impl FrameBuilder<'_, '_> {
    fn active_theme(
        &mut self,
        instance_id: InstanceId,
    ) -> Result<(Option<ThemeIdentity>, ThemeValues), String> {
        if let Some(cached) = self.active_themes.get(&instance_id) {
            return Ok(cached.clone());
        }
        let resolved = self.live.active_theme(instance_id)?;
        self.active_themes.insert(instance_id, resolved.clone());
        Ok(resolved)
    }

    fn build(
        &mut self,
        program: &ExecutableProgram,
    ) -> Result<(Vec<LayoutNodeSpec>, Vec<RenderElement>), String> {
        let root_comp_id = self.live.instance_component_id(InstanceId::ROOT);
        let mut root_layouts = Vec::new();
        let mut root_elements = Vec::new();
        let mut containers: Vec<ContainerFrame> = Vec::new();
        let mut stack: Vec<WalkFrame> = vec![
            WalkFrame::FinishInstance(InstanceId::ROOT),
            WalkFrame::Nodes {
                owner: InstanceId::ROOT,
                rendering: InstanceId::ROOT,
                env: LoopEnv::empty(),
                slice: NodeSlice::ViewRoots(root_comp_id),
                next: 0,
            },
        ];

        while let Some(top) = stack.last_mut() {
            match top {
                WalkFrame::FinishInstance(instance_id) => {
                    let id = *instance_id;
                    stack.pop();
                    self.live.record_instance_postorder(id);
                }
                WalkFrame::FinishContainer => {
                    stack.pop();
                    let done = containers.pop().expect("matching container frame");
                    let layout = LayoutNodeSpec {
                        style: done.layout_style,
                        children: done.child_layouts,
                        leaf: LeafContent::None,
                    };
                    let element = RenderElement {
                        tag: done.tag,
                        scroll_view: done.scroll_view,
                        component_id: done.component_id,
                        node_id: done.node_id,
                        theme: done.theme,
                        theme_values: done.theme_values,
                        style: done.style,
                        unresolved_style: done.unresolved_style,
                        style_selections: done.style_selections,
                        padding: done.padding,
                        content: RenderContent::Children(done.child_elements),
                    };
                    if let Some(parent) = containers.last_mut() {
                        parent.child_layouts.push(layout);
                        parent.child_elements.push(element);
                    } else {
                        root_layouts.push(layout);
                        root_elements.push(element);
                    }
                }
                WalkFrame::ForLoop {
                    owner,
                    rendering,
                    owner_comp_id,
                    node_id,
                    parent_env,
                    list,
                    next_index,
                    seen_keys,
                } => {
                    if *next_index >= list.len() {
                        stack.pop();
                        continue;
                    }
                    let idx = *next_index;
                    *next_index += 1;
                    let owner = *owner;
                    let rendering = *rendering;
                    let owner_comp_id = *owner_comp_id;
                    let node_id = *node_id;
                    let item = list.items()[idx].clone();
                    let parent_env = parent_env.clone();
                    let for_node = program
                        .component(owner_comp_id)
                        .node(node_id)
                        .as_for()
                        .expect("matching for view node");
                    let idx_i64 = i64::try_from(idx).unwrap_or(i64::MAX);
                    let key = match for_node.key() {
                        Some(key_expr) => {
                            let key_val = self.live.eval_in_key_env(
                                owner,
                                &parent_env,
                                for_node.item(),
                                &item,
                                key_expr,
                            )?;
                            let key = match key_val {
                                Value::Int(n) => LoopKey::Int(n),
                                Value::String(s) => LoopKey::String(s),
                                other => {
                                    return Err(format!(
                                        "`for` key expected `int` or `string`, found `{other}`"
                                    ));
                                }
                            };
                            if !seen_keys.insert(key.clone()) {
                                return Err(key.format_duplicate_error());
                            }
                            key
                        }
                        None => LoopKey::Int(idx_i64),
                    };
                    if !for_node.body().is_empty() {
                        let iter_env = parent_env.extend(
                            for_node.item(),
                            item,
                            for_node.index(),
                            idx_i64,
                            key,
                        );
                        stack.push(WalkFrame::Nodes {
                            owner,
                            rendering,
                            env: iter_env,
                            slice: NodeSlice::ForBody(owner_comp_id, node_id),
                            next: 0,
                        });
                    }
                }
                WalkFrame::Nodes {
                    owner,
                    rendering,
                    env,
                    slice,
                    next,
                } => {
                    let nodes = slice.resolve(program);
                    if *next >= nodes.len() {
                        stack.pop();
                        continue;
                    }
                    let node_id = nodes[*next];
                    *next += 1;
                    let owner = *owner;
                    let rendering = *rendering;
                    let env = env.clone();
                    let owner_comp_id = self.live.instance_component_id(owner);
                    let owner_comp = program.component(owner_comp_id);
                    match owner_comp.node(node_id).kind() {
                        ViewNodeKind::Element(el) => {
                            let element_depth = containers.len() + 1;
                            if element_depth > MAX_RENDERED_ELEMENT_DEPTH {
                                return Err(format!(
                                    "rendered element depth exceeded maximum ({MAX_RENDERED_ELEMENT_DEPTH})"
                                ));
                            }
                            let next_elements = self.element_count + 1;
                            if next_elements > MAX_RENDERED_ELEMENTS {
                                return Err(format!(
                                    "rendered elements per frame exceeded maximum ({MAX_RENDERED_ELEMENTS})"
                                ));
                            }
                            self.element_count = next_elements;

                            let kind = el.element();
                            let tag = kind.name();
                            let (unresolved_style, style_selections) =
                                if el.style_layers().is_empty() {
                                    (*el.style(), Box::new([]) as Box<[StyleBranchSelection]>)
                                } else {
                                    self.eval_style_layers(owner, &env, tag, el)?
                                };
                            let (theme_id, theme_values) = self.active_theme(rendering)?;
                            let style = resolve_node_style(unresolved_style, &theme_values)?;
                            let translucent = containers.last().map_or(0, |c| c.translucent)
                                + u8::from(is_translucent(style.opacity()));
                            if translucent > MAX_NESTED_TRANSLUCENT_ELEMENTS {
                                return Err(format!(
                                    "element `{tag}` in component `{}`: more than {MAX_NESTED_TRANSLUCENT_ELEMENTS} nested elements have an opacity between 0 and 1",
                                    owner_comp.name()
                                ));
                            }
                            let is_button = kind == BuiltinElement::Button;
                            let is_text_input = kind == BuiltinElement::TextInput;
                            let fallback_padding = if is_button || is_text_input {
                                theme_values.button_padding
                            } else {
                                0.0
                            };
                            let px = self
                                .length(
                                    owner,
                                    owner_comp,
                                    &env,
                                    tag,
                                    style.padding_x(),
                                    PixelRange::Dimension,
                                )?
                                .unwrap_or(fallback_padding);
                            let py = if style.padding_y() == style.padding_x() {
                                px
                            } else {
                                self.length(
                                    owner,
                                    owner_comp,
                                    &env,
                                    tag,
                                    style.padding_y(),
                                    PixelRange::Dimension,
                                )?
                                .unwrap_or(fallback_padding)
                            };
                            let mut layout_style = LayoutStyle {
                                padding_x: Some(px),
                                padding_y: Some(py),
                                width: self.length(
                                    owner,
                                    owner_comp,
                                    &env,
                                    tag,
                                    style.width(),
                                    PixelRange::Dimension,
                                )?,
                                height: self.length(
                                    owner,
                                    owner_comp,
                                    &env,
                                    tag,
                                    style.height(),
                                    PixelRange::Dimension,
                                )?,
                                min_width: style.min_width(),
                                max_width: style.max_width(),
                                min_height: style.min_height(),
                                max_height: style.max_height(),
                                grow: style.grow().unwrap_or(0.0),
                                shrink: style.shrink().unwrap_or(1.0),
                                ..Default::default()
                            };
                            match kind {
                                BuiltinElement::Column
                                | BuiltinElement::Row
                                | BuiltinElement::ScrollView => {
                                    let is_scroll_view = kind == BuiltinElement::ScrollView;
                                    layout_style.direction = if kind == BuiltinElement::Row {
                                        FlexDirection::Row
                                    } else {
                                        FlexDirection::Column
                                    };
                                    layout_style.gap = match el.gap() {
                                        Some(expr) => self.number(
                                            owner,
                                            &env,
                                            tag,
                                            "gap",
                                            expr,
                                            PixelRange::Dimension,
                                        )?,
                                        None => theme_values.gap,
                                    };
                                    layout_style.justify_content = if is_scroll_view {
                                        JustifyContent::Start
                                    } else {
                                        JustifyContent::Center
                                    };
                                    layout_style.scroll_container = is_scroll_view;
                                    layout_style.align_items = match el.align() {
                                        Some(Align::Center) => AlignItems::Center,
                                        Some(Align::End) => AlignItems::End,
                                        Some(Align::Stretch) => AlignItems::Stretch,
                                        Some(Align::Start) | None => AlignItems::Start,
                                    };
                                    let scroll_view = if is_scroll_view {
                                        let keys =
                                            self.live.retain_scroll_view_keys(owner, &env)?;
                                        Some(PreparedScrollView { owner, keys })
                                    } else {
                                        None
                                    };
                                    containers.push(ContainerFrame {
                                        tag,
                                        scroll_view,
                                        component_id: owner_comp_id,
                                        node_id,
                                        theme: theme_id,
                                        theme_values,
                                        style,
                                        unresolved_style,
                                        style_selections,
                                        padding: (px, py),
                                        layout_style,
                                        translucent,
                                        child_layouts: Vec::new(),
                                        child_elements: Vec::new(),
                                    });
                                    stack.push(WalkFrame::FinishContainer);
                                    if !el.children().is_empty() {
                                        stack.push(WalkFrame::Nodes {
                                            owner,
                                            rendering,
                                            env,
                                            slice: NodeSlice::ElementChildren(
                                                owner_comp_id,
                                                node_id,
                                            ),
                                            next: 0,
                                        });
                                    }
                                }
                                BuiltinElement::Text | BuiltinElement::Button => {
                                    let expr = el.label().ok_or_else(|| {
                                        format!("`{tag}` requires 1 positional argument")
                                    })?;
                                    let text =
                                        self.live.eval_in_env(owner, &env, expr)?.into_arc_str();
                                    charge_frame_text_bytes(
                                        &mut self.text_bytes,
                                        tag,
                                        text.len(),
                                        self.text_limit,
                                    )?;
                                    let font_size = self
                                        .length(
                                            owner,
                                            owner_comp,
                                            &env,
                                            tag,
                                            style.size(),
                                            PixelRange::FontSize,
                                        )?
                                        .unwrap_or(theme_values.font_size);
                                    let weight =
                                        match style.weight().unwrap_or(StyleWeight::Regular) {
                                            StyleWeight::Bold => FontWeight::Bold,
                                            StyleWeight::Medium => FontWeight::Medium,
                                            StyleWeight::Regular => FontWeight::Regular,
                                        };
                                    let natural = validate_measured_size(
                                        tag,
                                        (self.measure)(&text, font_size, weight, None),
                                    )?;
                                    let zero_width = validate_measured_size(
                                        tag,
                                        (self.measure)(&text, font_size, weight, Some(0.0)),
                                    )?;
                                    let label_id = self.labels.len();
                                    self.labels.push(LabelMeasureEntry::new(
                                        tag,
                                        Arc::clone(&text),
                                        font_size,
                                        weight,
                                        natural,
                                    ));
                                    let button =
                                        if is_button {
                                            let (keys, loop_values) = self
                                                .live
                                                .retain_button_loops(owner, &env, el.on_click())?;
                                            let id = self.next_button;
                                            self.next_button += 1;
                                            Some(PreparedButton {
                                                index: id,
                                                owner,
                                                keys,
                                                action: el.on_click(),
                                                loop_values,
                                            })
                                        } else {
                                            None
                                        };
                                    let layout = LayoutNodeSpec {
                                        style: layout_style,
                                        children: Vec::new(),
                                        leaf: LeafContent::Text(TextLeaf {
                                            id: label_id,
                                            natural,
                                            zero_width,
                                        }),
                                    };
                                    let element = RenderElement {
                                        tag,
                                        scroll_view: None,
                                        component_id: owner_comp_id,
                                        node_id,
                                        theme: theme_id,
                                        theme_values,
                                        style,
                                        unresolved_style,
                                        style_selections,
                                        padding: (px, py),
                                        content: RenderContent::Label {
                                            text,
                                            font_size,
                                            weight,
                                            button,
                                        },
                                    };
                                    if let Some(parent) = containers.last_mut() {
                                        parent.child_layouts.push(layout);
                                        parent.child_elements.push(element);
                                    } else {
                                        root_layouts.push(layout);
                                        root_elements.push(element);
                                    }
                                }
                                BuiltinElement::TextInput => {
                                    let value_expr = el.value().ok_or_else(|| {
                                        format!("`{tag}` requires a value expression")
                                    })?;
                                    let value = match self
                                        .live
                                        .eval_in_env(owner, &env, value_expr)?
                                    {
                                        Value::String(s) => s.text,
                                        other => {
                                            return Err(format!(
                                                "element `{tag}` value expected `string`, found `{other}`"
                                            ));
                                        }
                                    };
                                    let placeholder = match el.placeholder() {
                                        Some(expr) => {
                                            match self.live.eval_in_env(owner, &env, expr)? {
                                                Value::String(s) => Some(s.text),
                                                other => {
                                                    return Err(format!(
                                                        "element `{tag}` placeholder expected `string`, found `{other}`"
                                                    ));
                                                }
                                            }
                                        }
                                        None => None,
                                    };
                                    let (showing_placeholder, displayed_source) = match placeholder
                                    {
                                        Some(text) if value.is_empty() => (true, text),
                                        _ => (false, Arc::clone(&value)),
                                    };
                                    let (norm_len, has_break) =
                                        normalized_line_len(&displayed_source);
                                    charge_frame_text_bytes(
                                        &mut self.text_bytes,
                                        tag,
                                        norm_len,
                                        self.text_limit,
                                    )?;
                                    let displayed = normalize_displayed_line(
                                        displayed_source,
                                        norm_len,
                                        has_break,
                                    );
                                    let font_size = self
                                        .length(
                                            owner,
                                            owner_comp,
                                            &env,
                                            tag,
                                            style.size(),
                                            PixelRange::FontSize,
                                        )?
                                        .unwrap_or(theme_values.font_size);
                                    let weight =
                                        match style.weight().unwrap_or(StyleWeight::Regular) {
                                            StyleWeight::Bold => FontWeight::Bold,
                                            StyleWeight::Medium => FontWeight::Medium,
                                            StyleWeight::Regular => FontWeight::Regular,
                                        };
                                    let (keys, loop_values) = self.live.retain_text_input_loops(
                                        owner,
                                        &env,
                                        value_expr,
                                        el.on_change(),
                                        el.on_submit(),
                                    )?;
                                    let id = self.next_button;
                                    self.next_button += 1;
                                    let input = PreparedTextInput {
                                        index: id,
                                        owner,
                                        keys,
                                        on_change: el.on_change(),
                                        on_submit: el.on_submit(),
                                        loop_values,
                                    };
                                    let content_size = Size {
                                        width: 10.0 * font_size,
                                        height: (1.25 * font_size).ceil(),
                                    };
                                    let layout = LayoutNodeSpec {
                                        style: layout_style,
                                        children: Vec::new(),
                                        leaf: LeafContent::Fixed(content_size),
                                    };
                                    let element = RenderElement {
                                        tag,
                                        scroll_view: None,
                                        component_id: owner_comp_id,
                                        node_id,
                                        theme: theme_id,
                                        theme_values,
                                        style,
                                        unresolved_style,
                                        style_selections,
                                        padding: (px, py),
                                        content: RenderContent::TextInput {
                                            value,
                                            displayed,
                                            showing_placeholder,
                                            font_size,
                                            weight,
                                            input,
                                        },
                                    };
                                    if let Some(parent) = containers.last_mut() {
                                        parent.child_layouts.push(layout);
                                        parent.child_elements.push(element);
                                    } else {
                                        root_layouts.push(layout);
                                        root_elements.push(element);
                                    }
                                }
                            }
                        }
                        ViewNodeKind::Call(call) => {
                            let child_id = self.live.ensure_child_instance(
                                rendering,
                                owner,
                                node_id,
                                call.callee(),
                                call.site_ordinal(),
                                &env,
                                self.migration.as_deref_mut(),
                            )?;
                            self.call_envs.insert(child_id, env);
                            stack.push(WalkFrame::FinishInstance(child_id));
                            stack.push(WalkFrame::Nodes {
                                owner: child_id,
                                rendering: child_id,
                                env: LoopEnv::empty(),
                                slice: NodeSlice::ViewRoots(call.callee()),
                                next: 0,
                            });
                        }
                        ViewNodeKind::Outlet(outlet) => {
                            if let Some((call_owner, call_node_id)) =
                                self.live.instance_call_site(owner)
                            {
                                let call_owner_comp_id =
                                    self.live.instance_component_id(call_owner);
                                let call_owner_comp = program.component(call_owner_comp_id);
                                if let Some(call) = call_owner_comp.node(call_node_id).as_call() {
                                    let slot_slice = match outlet.name() {
                                        None if !call.default_content().is_empty() => {
                                            Some(NodeSlice::CallDefaultSlot(
                                                call_owner_comp_id,
                                                call_node_id,
                                            ))
                                        }
                                        Some(name) => call
                                            .named_slots()
                                            .iter()
                                            .position(|s| s.name() == name && !s.nodes().is_empty())
                                            .map(|idx| {
                                                NodeSlice::CallNamedSlot(
                                                    call_owner_comp_id,
                                                    call_node_id,
                                                    idx,
                                                )
                                            }),
                                        None => None,
                                    };
                                    if let Some(slot_slice) = slot_slice {
                                        let call_env =
                                            self.call_envs.get(&owner).cloned().unwrap_or_default();
                                        stack.push(WalkFrame::Nodes {
                                            owner: call_owner,
                                            rendering,
                                            env: call_env,
                                            slice: slot_slice,
                                            next: 0,
                                        });
                                    }
                                }
                            }
                        }
                        ViewNodeKind::If(if_node) => {
                            let mut matched = false;
                            let mut selected_slice = None;
                            let mut selected_env = env.clone();
                            for (branch_idx, branch) in if_node.branches().iter().enumerate() {
                                let taken = if let Some(binding_var) = branch.binding() {
                                    match self.live.eval_in_env(owner, &env, branch.condition())? {
                                        Value::None => false,
                                        Value::Some(cells) => {
                                            let inner = cells.items().first().cloned().ok_or_else(
                                                || "malformed `some` value".to_string(),
                                            )?;
                                            selected_env = env.extend_pattern(binding_var, inner);
                                            true
                                        }
                                        other => {
                                            return Err(format!(
                                                "`if some(...)` expected an option, found `{other}`"
                                            ));
                                        }
                                    }
                                } else {
                                    match self.live.eval_in_env(owner, &env, branch.condition())? {
                                        Value::Bool(b) => b,
                                        other => {
                                            return Err(format!(
                                                "`if` condition expected `bool`, found `{other}`"
                                            ));
                                        }
                                    }
                                };
                                if taken {
                                    matched = true;
                                    if !branch.nodes().is_empty() {
                                        selected_slice = Some(NodeSlice::IfBranch(
                                            owner_comp_id,
                                            node_id,
                                            branch_idx,
                                        ));
                                    }
                                    break;
                                }
                            }
                            if !matched && !if_node.else_nodes().is_empty() {
                                selected_slice = Some(NodeSlice::IfElse(owner_comp_id, node_id));
                            }
                            if let Some(slice) = selected_slice {
                                stack.push(WalkFrame::Nodes {
                                    owner,
                                    rendering,
                                    env: selected_env,
                                    slice,
                                    next: 0,
                                });
                            }
                        }
                        ViewNodeKind::For(for_node) => {
                            let list = match self.live.eval_in_env(owner, &env, for_node.list())? {
                                Value::List(items) => items,
                                other => {
                                    return Err(format!(
                                        "`for` list expected a list, found `{other}`"
                                    ));
                                }
                            };
                            let list_len = list.len();
                            let next_iters = self.loop_iterations.checked_add(list_len);
                            if !matches!(next_iters, Some(n) if n <= MAX_LOOP_ITERATIONS_PER_FRAME)
                            {
                                return Err(format!(
                                    "loop iterations per frame exceeded maximum ({MAX_LOOP_ITERATIONS_PER_FRAME})"
                                ));
                            }
                            self.loop_iterations = next_iters.unwrap();
                            if list_len > 0
                                && (for_node.key().is_some() || !for_node.body().is_empty())
                            {
                                stack.push(WalkFrame::ForLoop {
                                    owner,
                                    rendering,
                                    owner_comp_id,
                                    node_id,
                                    parent_env: env,
                                    list,
                                    next_index: 0,
                                    seen_keys: HashSet::new(),
                                });
                            }
                        }
                    }
                }
            }
        }
        Ok((root_layouts, root_elements))
    }

    #[inline(never)]
    fn eval_style_layers(
        &mut self,
        owner: InstanceId,
        env: &LoopEnv,
        tag: &str,
        el: &ElementViewNode,
    ) -> Result<(NodeStyle, Box<[StyleBranchSelection]>), String> {
        let layers = el.style_layers();
        let mut style = *el.style();
        let mut selections = Vec::with_capacity(layers.len());
        for layer in layers {
            let mut selected = StyleBranchSelection::None;
            let mut matched_style: Option<&NodeStyle> = None;
            for (branch_idx, branch) in layer.branches().iter().enumerate() {
                let cond = match self.live.eval_in_env(owner, env, branch.condition()) {
                    Ok(Value::Bool(b)) => b,
                    Ok(other) => {
                        return Err(format!(
                            "element `{tag}` modifier `use`: condition expected `bool`, found `{other}`"
                        ));
                    }
                    Err(err) => {
                        return Err(format!("element `{tag}` modifier `use`: {err}"));
                    }
                };
                if cond {
                    selected = StyleBranchSelection::Branch(branch_idx);
                    matched_style = Some(branch.style());
                    break;
                }
            }
            if let Some(branch_style) = matched_style {
                style.overlay(*branch_style);
            } else if let Some(else_style) = layer.else_style() {
                selected = StyleBranchSelection::Else;
                style.overlay(*else_style);
            }
            if !layer.after().is_empty() {
                style.overlay(*layer.after());
            }
            selections.push(selected);
        }
        Ok((style, selections.into_boxed_slice()))
    }

    fn length(
        &mut self,
        owner: InstanceId,
        owner_comp: &Component,
        env: &LoopEnv,
        tag: &str,
        length: Option<NodeLength>,
        range: PixelRange,
    ) -> Result<Option<f32>, String> {
        match length {
            None => Ok(None),
            Some(NodeLength::Px(px)) => Ok(Some(px)),
            Some(NodeLength::Token(token)) => Err(format!(
                "internal error: unresolved theme token `{token}` on element `{tag}`"
            )),
            Some(NodeLength::Binding(binding_id)) => {
                let binding = owner_comp
                    .bindings()
                    .get(binding_id.index())
                    .ok_or("missing compiled style binding")?;
                self.number(owner, env, tag, binding.arg_name(), binding.expr(), range)
                    .map(Some)
            }
        }
    }

    fn number(
        &mut self,
        owner: InstanceId,
        env: &LoopEnv,
        tag: &str,
        arg_name: &str,
        expr: &TypedExpr,
        range: PixelRange,
    ) -> Result<f32, String> {
        let value = match self.live.eval_in_env(owner, env, expr)? {
            Value::Int(v) => v as f64,
            Value::Float(v) => v,
            other => {
                return Err(format!(
                    "element `{tag}` argument `{arg_name}` expected number, found `{other}`"
                ))
            }
        };
        checked_f32_value(tag, arg_name, value, range)
    }
}

fn emit_focus_ring(display_list: &mut DisplayList, rect: Rect, radius: f32, accent: Rgba8) {
    let clamped_radius = radius.min(rect.width.min(rect.height) * 0.5);
    let ring_radius = if clamped_radius <= 0.0 {
        0.0
    } else {
        clamped_radius + FOCUS_RING_OUTSET
    };
    display_list.push(PaintCommand::StrokeRoundedRect {
        rect: Rect {
            x: rect.x - FOCUS_RING_OUTSET,
            y: rect.y - FOCUS_RING_OUTSET,
            width: rect.width + FOCUS_RING_OUTSET * 2.0,
            height: rect.height + FOCUS_RING_OUTSET * 2.0,
        },
        radius: ring_radius,
        stroke_width: FOCUS_RING_STROKE_WIDTH,
        color: Color::from_rgba8(accent.0),
    });
}

fn is_translucent(opacity: f32) -> bool {
    opacity > 0.0 && opacity < 1.0
}

/// Paint what lies below the content of an element: its shadow, background and border.
fn paint_decoration(
    display_list: &mut DisplayList,
    rect: Rect,
    radius: f32,
    shadow: Option<ResolvedShadow>,
    fill: Option<ResolvedFill>,
    border: Option<(f32, Color)>,
) {
    if let Some(shadow) = shadow.filter(|shadow| shadow.color.0[3] != 0) {
        display_list.push(PaintCommand::DrawShadow {
            rect,
            radius,
            offset_x: shadow.x,
            offset_y: shadow.y,
            blur: shadow.blur,
            color: Color::from_rgba8(shadow.color.0),
            under_box: fill.is_some_and(|fill| fill.is_opaque()),
        });
    }
    display_list.paint_box(rect, radius, fill.map(ResolvedFill::to_box_fill), border);
}

/// What ends with the subtree of a container, when the walk stack is back at `at`. The ends of one
/// element are taken last first, so its clip ends before its opacity.
struct SubtreeEnd {
    at: usize,
    kind: EndKind,
}

enum EndKind {
    ScrollView,
    Clip,
    Opacity,
    /// Opacity 0: drop what was painted from this length on.
    Invisible(usize),
}

impl PaintState {
    fn refresh_clips(&mut self) {
        self.current_clips =
            (!self.clip_stack.is_empty()).then(|| Arc::from(self.clip_stack.as_slice()));
    }

    fn push_clip(&mut self, clip: ClipViewport) {
        self.display_list.push(PaintCommand::PushClip {
            rect: clip.rect,
            radius: clip.radius,
        });
        self.clip_stack.push(clip);
        self.refresh_clips();
    }

    fn pop_clip(&mut self) {
        self.display_list.push(PaintCommand::PopClip);
        self.clip_stack.pop();
        self.refresh_clips();
    }

    fn end_subtree(&mut self, kind: EndKind) {
        match kind {
            EndKind::ScrollView => {
                self.pop_clip();
                self.scroll_parent_stack.pop();
                self.scroll_shift_stack.pop();
            }
            EndKind::Clip => self.pop_clip(),
            EndKind::Opacity => self.display_list.push(PaintCommand::PopOpacity),
            EndKind::Invisible(len) => self.display_list.truncate(len),
        }
    }
}

struct PaintState {
    display_list: DisplayList,
    hit_buttons: Vec<HitButton>,
    focus_order: Vec<FocusEntry>,
    focused_order_index: Option<usize>,
    staged_edit_state: Option<EditState>,
    staged_cancel_composition: bool,
    staged_cursor_area: Option<Rect>,
    clip_stack: Vec<ClipViewport>,
    current_clips: Option<Arc<[ClipViewport]>>,
    scroll_parent_stack: Vec<usize>,
    scroll_shift_stack: Vec<f32>,
    scroll_views: Vec<CommittedScrollView>,
    scroll_offsets: ScrollOffsetMap,
    text_bytes: usize,
    text_limit: usize,
    /// `Some` when the elements are recorded.
    nodes: Option<Vec<NodeRecord>>,
}

#[allow(clippy::too_many_arguments)]
fn emit_element<'a>(
    elem: RenderElement,
    layout: &'a LayoutNodeResult,
    generation: u64,
    hovered_button: Option<usize>,
    pressed_button: Option<usize>,
    focused_target: Option<usize>,
    focused_edit: Option<&EditState>,
    committed_scroll_offsets: &ScrollOffsetMap,
    scroll_overrides: &ScrollOffsetMap,
    text_query: &mut dyn TextQuery,
    state: &mut PaintState,
    stack: &mut Vec<(RenderElement, &'a LayoutNodeResult)>,
    ends: &mut Vec<SubtreeEnd>,
) -> Result<(), String> {
    let raw_rect = validate_rect(elem.tag, layout.rect)?;
    let scroll_shift = state.scroll_shift_stack.last().copied().unwrap_or(0.0);
    let rect = validate_rect(
        elem.tag,
        Rect {
            x: raw_rect.x,
            y: raw_rect.y - scroll_shift,
            width: raw_rect.width,
            height: raw_rect.height,
        },
    )?;
    let border = elem
        .border()
        .map(|(width, color)| (width, Color::from_rgba8(color.0)));
    let fill = elem.background(hovered_button, pressed_button);
    let opacity = elem.style.opacity();
    let shadow = elem.style.shadow();
    let clips_children = elem.style.clip();
    let content_rect = elem.content_rect(rect);
    let radius = elem.radius();
    let label_color = elem.label_color();
    let node = elem.node_id;
    let scroll_view = elem.scroll_view;
    if let Some(nodes) = state.nodes.as_mut() {
        // An interactive element is the next entry of the focus order.
        let next_focus = state.focus_order.len();
        let (text, focus_index, children) = match &elem.content {
            RenderContent::Children(children) => (None, None, children.len()),
            RenderContent::Label { text, button, .. } => (
                Some(Arc::clone(text)),
                button.as_ref().map(|_| next_focus),
                0,
            ),
            RenderContent::TextInput { value, .. } => {
                (Some(Arc::clone(value)), Some(next_focus), 0)
            }
        };
        nodes.push(NodeRecord {
            tag: elem.tag,
            rect,
            clips: state.current_clips.clone(),
            text,
            focus_index,
            children,
            end: 0,
        });
    }
    // Taken before anything of the element is painted, so that opacity 0 can drop all of it.
    let start = state.display_list.len();
    let translucent = is_translucent(opacity);
    if translucent {
        state
            .display_list
            .push(PaintCommand::PushOpacity { opacity });
    }
    match elem.content {
        RenderContent::Children(children) => {
            paint_decoration(&mut state.display_list, rect, radius, shadow, fill, border);
            // The ends lie below the children on the walk stack, in the order they are taken.
            let at = stack.len();
            if translucent {
                ends.push(SubtreeEnd {
                    at,
                    kind: EndKind::Opacity,
                });
            } else if opacity <= 0.0 {
                ends.push(SubtreeEnd {
                    at,
                    kind: EndKind::Invisible(start),
                });
            }
            if let Some(sv) = scroll_view {
                let range = validate_scroll_range(elem.tag, layout.scroll_height)?;
                let occ = OccurrenceId {
                    generation,
                    owner: sv.owner,
                    node,
                    keys: sv.keys,
                };
                let offset = if let Some(overridden) = scroll_overrides.get(&occ) {
                    clamp_scroll_offset(overridden, range)
                } else {
                    clamp_scroll_offset(committed_scroll_offsets.get(&occ).unwrap_or(0.0), range)
                };
                let clip = ClipViewport::new(rect, radius);
                let parent = state.scroll_parent_stack.last().copied();
                let sv_idx = state.scroll_views.len();
                state.scroll_views.push(CommittedScrollView {
                    occurrence: occ.clone(),
                    offset,
                    range,
                    viewport: clip,
                    clips: state.current_clips.clone(),
                    parent,
                });
                state.scroll_offsets.insert(occ, offset);
                state.push_clip(clip);
                state.scroll_parent_stack.push(sv_idx);
                state.scroll_shift_stack.push(scroll_shift + offset.round());
                ends.push(SubtreeEnd {
                    at,
                    kind: EndKind::ScrollView,
                });
            } else if clips_children {
                state.push_clip(ClipViewport::new(rect, radius));
                ends.push(SubtreeEnd {
                    at,
                    kind: EndKind::Clip,
                });
            }
            stack.extend(children.into_iter().zip(&layout.children).rev());
            return Ok(());
        }
        RenderContent::TextInput {
            value,
            displayed,
            showing_placeholder,
            font_size,
            weight,
            input,
        } => {
            let is_focused = focused_target == Some(input.index);
            let occurrence = OccurrenceId {
                generation,
                owner: input.owner,
                node,
                keys: input.keys.clone(),
            };
            if is_focused {
                state.focused_order_index = Some(state.focus_order.len());
            }
            state.focus_order.push(FocusEntry {
                occurrence,
                kind: FocusKind::TextInput,
                rect,
                action: None,
                loop_values: input.loop_values,
                text_input: Some(FocusTextInput {
                    on_change: input.on_change,
                    on_submit: input.on_submit,
                    frame_value: Box::from(value.as_ref()),
                    content_rect,
                    font_size,
                    weight,
                }),
            });
            state.hit_buttons.push(HitButton {
                #[cfg(test)]
                index: input.index,
                kind: FocusKind::TextInput,
                owner: input.owner,
                node,
                keys: input.keys,
                action: None,
                loop_values: Box::new([]),
                rect,
                clips: state.current_clips.clone(),
            });

            let line_height = (1.25 * font_size).ceil();
            let line_y = content_rect.y + (content_rect.height - line_height) * 0.5;
            let (effective_showing_placeholder, displayed_line, offset_x, caret_x, underline_spans) =
                if is_focused {
                    let value_scalars = value.chars().count();
                    let (mut staged, canceled_composition) = match focused_edit {
                        Some(prev) if prev.text.as_str() == value.as_ref() => (
                            EditState {
                                text: prev.text.clone(),
                                caret: prev.caret.min(value_scalars),
                                text_offset: if prev.text_offset.is_finite() {
                                    prev.text_offset
                                } else {
                                    0.0
                                },
                                composition: prev.composition.clone(),
                            },
                            false,
                        ),
                        Some(prev) => (
                            EditState {
                                text: value.as_ref().to_owned(),
                                caret: value_scalars,
                                text_offset: if prev.text_offset.is_finite() {
                                    prev.text_offset
                                } else {
                                    0.0
                                },
                                composition: None,
                            },
                            prev.composition.is_some(),
                        ),
                        None => (
                            EditState {
                                text: value.as_ref().to_owned(),
                                caret: value_scalars,
                                text_offset: 0.0,
                                composition: None,
                            },
                            false,
                        ),
                    };
                    if canceled_composition {
                        state.staged_cancel_composition = true;
                    }

                    let (
                        effective_showing_placeholder,
                        displayed_line,
                        offset_x,
                        anchor_x,
                        caret_x,
                        underline_spans,
                    ) = if let Some(preedit) = staged.shown_preedit() {
                        let (edit_norm_len, _) = normalized_line_len(&staged.text);
                        let (preedit_norm_len, _) = normalized_line_len(&preedit.text);
                        let combined_norm_len =
                            edit_norm_len.checked_add(preedit_norm_len).ok_or_else(|| {
                                format!(
                                    "element `TextInput` exceeded per-frame text presentation budget ({} bytes)",
                                    state.text_limit
                                )
                            })?;
                        replace_frame_text_bytes(
                            &mut state.text_bytes,
                            elem.tag,
                            displayed.len(),
                            combined_norm_len,
                            state.text_limit,
                        )?;
                        let (displayed_line, preedit_range, cursor_start) =
                            build_preedit_displayed_line(
                                &staged.text,
                                staged.caret,
                                preedit,
                                combined_norm_len,
                            );
                        let w = content_rect.width;
                        let e = validate_text_metric(
                            "line_width",
                            text_query.line_width(&displayed_line, font_size, weight),
                        )?;
                        let anchor_byte = cursor_start.unwrap_or(preedit_range.end);
                        let c = validate_text_metric(
                            "line_caret_x",
                            text_query.line_caret_x(
                                &displayed_line,
                                font_size,
                                weight,
                                anchor_byte,
                            ),
                        )?;
                        let max_rel = (w - CARET_WIDTH).max(0.0);
                        let min_offset = c - max_rel;
                        let mut offset = staged.text_offset.clamp(min_offset, c);
                        let max_scroll = (e + CARET_WIDTH - w).max(0.0);
                        offset = offset.clamp(0.0, max_scroll);
                        staged.text_offset = offset;

                        let raw_spans = text_query.line_spans(
                            &displayed_line,
                            font_size,
                            weight,
                            preedit_range,
                        );
                        let mut spans = Vec::with_capacity(raw_spans.len());
                        for (lo, hi) in raw_spans {
                            spans.push(validate_text_span(lo, hi)?);
                        }

                        let anchor_x = content_rect.x + c - offset;
                        let caret_x = cursor_start.map(|_| anchor_x);
                        (false, displayed_line, offset, anchor_x, caret_x, spans)
                    } else if showing_placeholder {
                        staged.text_offset = 0.0;
                        (
                            true,
                            displayed,
                            0.0,
                            content_rect.x,
                            Some(content_rect.x),
                            Vec::new(),
                        )
                    } else {
                        let w = content_rect.width;
                        let caret_byte = scalar_to_byte(&displayed, staged.caret);
                        let e = validate_text_metric(
                            "line_width",
                            text_query.line_width(&displayed, font_size, weight),
                        )?;
                        let c = validate_text_metric(
                            "line_caret_x",
                            text_query.line_caret_x(&displayed, font_size, weight, caret_byte),
                        )?;
                        let max_rel = (w - CARET_WIDTH).max(0.0);
                        let min_offset = c - max_rel;
                        let mut offset = staged.text_offset.clamp(min_offset, c);
                        let max_scroll = (e + CARET_WIDTH - w).max(0.0);
                        offset = offset.clamp(0.0, max_scroll);
                        staged.text_offset = offset;
                        let anchor_x = content_rect.x + c - offset;
                        (
                            false,
                            displayed,
                            offset,
                            anchor_x,
                            Some(anchor_x),
                            Vec::new(),
                        )
                    };

                    let raw_anchor = Rect {
                        x: anchor_x,
                        y: line_y,
                        width: CARET_WIDTH,
                        height: line_height,
                    };
                    state.staged_cursor_area = intersect_with_clips(
                        intersect_rects(raw_anchor, content_rect),
                        &state.clip_stack,
                    );
                    state.staged_edit_state = Some(staged);
                    (
                        effective_showing_placeholder,
                        displayed_line,
                        offset_x,
                        caret_x,
                        underline_spans,
                    )
                } else {
                    (showing_placeholder, displayed, 0.0, None, Vec::new())
                };

            let caret_color = label_color.unwrap_or(elem.theme_values.text);
            let text_color = if effective_showing_placeholder {
                elem.theme_values.muted
            } else {
                caret_color
            };
            paint_decoration(&mut state.display_list, rect, radius, shadow, fill, border);
            state.display_list.push(PaintCommand::DrawTextLine {
                rect: content_rect,
                offset_x,
                text: displayed_line,
                font_size,
                weight,
                color: Color::from_rgba8(text_color.0),
            });
            for (span_start, span_end) in underline_spans {
                let raw_underline = Rect {
                    x: content_rect.x + span_start - offset_x,
                    y: line_y + line_height - PREEDIT_UNDERLINE_HEIGHT,
                    width: span_end - span_start,
                    height: PREEDIT_UNDERLINE_HEIGHT,
                };
                if let Some(underline_rect) = intersect_rects(raw_underline, content_rect) {
                    state.display_list.push(PaintCommand::FillRoundedRect {
                        rect: underline_rect,
                        radius: 0.0,
                        color: Color::from_rgba8(caret_color.0),
                    });
                }
            }
            if let Some(caret_x) = caret_x {
                let raw_caret = Rect {
                    x: caret_x,
                    y: line_y,
                    width: CARET_WIDTH,
                    height: line_height,
                };
                if let Some(caret_rect) = intersect_rects(raw_caret, content_rect) {
                    state.display_list.push(PaintCommand::FillRoundedRect {
                        rect: caret_rect,
                        radius: 0.0,
                        color: Color::from_rgba8(caret_color.0),
                    });
                }
            }
            if is_focused {
                emit_focus_ring(
                    &mut state.display_list,
                    rect,
                    radius,
                    elem.theme_values.accent,
                );
            }
        }
        RenderContent::Label {
            text,
            font_size,
            weight,
            button,
        } => {
            let is_focused = if let Some(btn) = button {
                let is_focused = focused_target == Some(btn.index);
                let occurrence = OccurrenceId {
                    generation,
                    owner: btn.owner,
                    node,
                    keys: btn.keys.clone(),
                };
                if is_focused {
                    state.focused_order_index = Some(state.focus_order.len());
                }
                state.focus_order.push(FocusEntry {
                    occurrence,
                    kind: FocusKind::Button,
                    rect,
                    action: btn.action,
                    loop_values: btn.loop_values.clone(),
                    text_input: None,
                });
                state.hit_buttons.push(HitButton {
                    #[cfg(test)]
                    index: btn.index,
                    kind: FocusKind::Button,
                    owner: btn.owner,
                    node,
                    keys: btn.keys,
                    action: btn.action,
                    loop_values: btn.loop_values,
                    rect,
                    clips: state.current_clips.clone(),
                });
                is_focused
            } else {
                false
            };
            let wrap_width = layout.unrounded_content_width.ok_or_else(|| {
                format!("element `{}` is missing its layout wrap width", elem.tag)
            })?;
            if !wrap_width.is_finite() || wrap_width < 0.0 {
                return Err(format!(
                    "element `{}` produced invalid layout wrap width ({wrap_width})",
                    elem.tag
                ));
            }
            paint_decoration(&mut state.display_list, rect, radius, shadow, fill, border);
            state.display_list.push(PaintCommand::DrawText {
                rect: content_rect,
                wrap_width,
                text,
                font_size,
                weight,
                color: Color::from_rgba8(label_color.unwrap_or(elem.theme_values.text).0),
                align: TextAlign::Center,
            });
            if is_focused {
                emit_focus_ring(
                    &mut state.display_list,
                    rect,
                    radius,
                    elem.theme_values.accent,
                );
            }
        }
    }
    // A label or an input ends here; a container ends after its children.
    if translucent {
        state.display_list.push(PaintCommand::PopOpacity);
    } else if opacity <= 0.0 {
        state.display_list.truncate(start);
    }
    Ok(())
}

/// Top-most (reverse draw order) hit test over committed targets, honoring rounded scroll-view and
/// element clips.
pub(crate) fn hit_test_button(buttons: &[HitButton], x: f32, y: f32) -> Option<&HitButton> {
    buttons.iter().rev().find(|b| b.contains(x, y))
}

#[cfg(test)]
pub(crate) fn hit_test_buttons(buttons: &[HitButton], x: f32, y: f32) -> Option<usize> {
    hit_test_button(buttons, x, y).map(|b| b.index)
}
