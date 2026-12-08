use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use weft_compiler::program::{
    ActionId, Align, CallViewNode, Component, ComponentId, ElementViewNode, LoopVarId, NodeId,
    NodeLength, NodeStyle, TypedExpr, ViewNodeKind,
};
use weft_compiler::{
    BuiltinElement, ExecutableProgram, PixelRange, StyleColor, StyleNumber, StyleWeight,
    ThemeValues, MAX_LAYOUT_DIM,
};
use weft_layout::{
    compute_layout, AlignItems, FlexDirection, JustifyContent, LayoutNodeResult, LayoutNodeSpec,
    LayoutStyle, LeafContent, Rect, Size, TextLeaf,
};
use weft_render::{Color, DisplayList, FontWeight, PaintCommand, TextAlign};
use weft_syntax::Rgba8;

use crate::live::{InstanceId, LiveComponent, LoopEnv, LoopKey};
use crate::reload::MigrationContext;
use crate::value::{Compound, ThemeIdentity, Value};

/// Maximum cumulative UTF-8 text bytes presented across all `Text` and `Button` elements in a
/// single frame (checked before text measurement / shaping, independent of component storage).
pub const DEFAULT_MAX_FRAME_TEXT_BYTES: usize = 512 * 1024;
/// Maximum rendered built-in elements in a single frame (RFC 0007 Limits).
pub(crate) const MAX_RENDERED_ELEMENTS: usize = 20_000;
/// Maximum rendered built-in element nesting depth, with root elements at depth 1 (RFC 0007 Limits).
pub(crate) const MAX_RENDERED_ELEMENT_DEPTH: usize = 256;
/// Maximum `for` loop iterations counted across one frame preparation, including iterations whose
/// body renders nothing (RFC 0007 Limits).
pub(crate) const MAX_LOOP_ITERATIONS_PER_FRAME: usize = 100_000;

/// Identity of one rendered button occurrence across frames (RFC 0007 Frame preparation and input).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ButtonOccurrence {
    pub(crate) generation: u64,
    pub(crate) owner: InstanceId,
    pub(crate) node: NodeId,
    pub(crate) keys: Box<[LoopKey]>,
}

#[derive(Debug, Clone)]
pub struct HitButton {
    #[cfg(test)]
    pub(crate) index: usize,
    pub(crate) rect: Rect,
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

    pub(crate) fn occurrence(&self, generation: u64) -> ButtonOccurrence {
        ButtonOccurrence {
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

/// Concrete style values for a rendered element after resolving theme token references against
/// the element's active theme.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedNodeStyle {
    padding_x: Option<NodeLength>,
    padding_y: Option<NodeLength>,
    width: Option<NodeLength>,
    height: Option<NodeLength>,
    bg: Option<Rgba8>,
    hover_bg: Option<Rgba8>,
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

    pub const fn bg(&self) -> Option<Rgba8> {
        self.bg
    }

    pub const fn hover_bg(&self) -> Option<Rgba8> {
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
        bg: style.bg().map(|v| resolve_color(v, theme)).transpose()?,
        hover_bg: style
            .hover_bg()
            .map(|v| resolve_color(v, theme))
            .transpose()?,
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
    })
}

pub(crate) struct RenderElement {
    tag: &'static str,
    component_id: ComponentId,
    node_id: NodeId,
    theme: Option<ThemeIdentity>,
    theme_values: ThemeValues,
    style: ResolvedNodeStyle,
    unresolved_style: NodeStyle,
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

pub(crate) enum RenderContent {
    Children(Vec<RenderElement>),
    Label {
        text: Arc<str>,
        font_size: f32,
        weight: FontWeight,
        button: Option<PreparedButton>,
    },
}

impl RenderElement {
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

    fn radius(&self) -> f32 {
        self.style.radius().unwrap_or_else(|| {
            if self.is_button() {
                self.theme_values.button_radius
            } else {
                0.0
            }
        })
    }

    fn label_color(&self) -> Option<Rgba8> {
        match &self.content {
            RenderContent::Label { .. } => {
                Some(self.style.color().unwrap_or(self.theme_values.text))
            }
            RenderContent::Children(_) => None,
        }
    }

    fn background(
        &self,
        hovered_button: Option<usize>,
        pressed_button: Option<usize>,
    ) -> Option<Rgba8> {
        let RenderContent::Label {
            button: Some(btn), ..
        } = &self.content
        else {
            return self.style.bg();
        };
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
            .or(Some(default_bg))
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
}

/// Borrowed read-only view of a node inside a [`PreparedFrame`].
#[derive(Clone, Copy)]
pub struct PreparedNode<'a> {
    element: &'a RenderElement,
    spec: &'a LayoutNodeSpec,
    layout: &'a LayoutNodeResult,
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
            })
    }

    pub fn node_at(&self, indices: &[usize]) -> Option<PreparedNode<'_>> {
        let (&first, rest) = indices.split_first()?;
        let mut node = PreparedNode {
            element: self.elements.get(first)?,
            spec: self.spec.children.get(first)?,
            layout: self.layout.children.get(first)?,
        };
        for &i in rest {
            node = node.child(i)?;
        }
        Some(node)
    }

    pub(crate) fn button_occurrence_at(
        &self,
        x: f32,
        y: f32,
        generation: u64,
    ) -> Option<(usize, ButtonOccurrence)> {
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
                        stack.push((children, &last_layout.children));
                    }
                }
                RenderContent::Label {
                    button: Some(btn), ..
                } if last_layout.rect.contains(x, y) => {
                    return Some((
                        btn.index,
                        ButtonOccurrence {
                            generation,
                            owner: btn.owner,
                            node: last_elem.node_id,
                            keys: btn.keys.clone(),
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
        target: &ButtonOccurrence,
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
                    _ => {}
                }
            }
        }
        None
    }

    pub(crate) fn paint(
        self,
        hovered_button: Option<usize>,
        pressed_button: Option<usize>,
    ) -> Result<(DisplayList, Vec<HitButton>), String> {
        let mut display_list = DisplayList::new();
        let mut hit_buttons = Vec::new();
        let mut stack: Vec<(RenderElement, &LayoutNodeResult)> = self
            .elements
            .into_iter()
            .zip(&self.layout.children)
            .rev()
            .collect();
        while let Some((elem, layout)) = stack.pop() {
            emit_element(
                elem,
                layout,
                hovered_button,
                pressed_button,
                &mut display_list,
                &mut hit_buttons,
                &mut stack,
            )?;
        }
        Ok((display_list, hit_buttons))
    }
}

impl<'a> PreparedNode<'a> {
    fn child(&self, index: usize) -> Option<PreparedNode<'a>> {
        let elems = match &self.element.content {
            RenderContent::Children(nodes) => nodes,
            RenderContent::Label { .. } => return None,
        };
        Some(PreparedNode {
            element: elems.get(index)?,
            spec: self.spec.children.get(index)?,
            layout: self.layout.children.get(index)?,
        })
    }

    pub fn children(&self) -> impl ExactSizeIterator<Item = PreparedNode<'a>> {
        let elems: &'a [RenderElement] = match &self.element.content {
            RenderContent::Children(nodes) => nodes,
            RenderContent::Label { .. } => &[],
        };
        elems
            .iter()
            .zip(&self.spec.children)
            .zip(&self.layout.children)
            .map(|((element, spec), layout)| PreparedNode {
                element,
                spec,
                layout,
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

    pub fn label_text(&self) -> Option<&'a str> {
        match &self.element.content {
            RenderContent::Label { text, .. } => Some(text.as_ref()),
            RenderContent::Children(_) => None,
        }
    }

    pub fn font_size(&self) -> Option<f32> {
        match &self.element.content {
            RenderContent::Label { font_size, .. } => Some(*font_size),
            RenderContent::Children(_) => None,
        }
    }

    pub fn font_weight(&self) -> Option<FontWeight> {
        match &self.element.content {
            RenderContent::Label { weight, .. } => Some(*weight),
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
    /// default for unstyled buttons.
    pub fn radius(&self) -> f32 {
        self.element.radius()
    }

    pub fn button_index(&self) -> Option<usize> {
        match &self.element.content {
            RenderContent::Label { button, .. } => button.as_ref().map(|b| b.index),
            RenderContent::Children(_) => None,
        }
    }

    pub fn style(&self) -> ResolvedNodeStyle {
        self.element.style
    }

    /// Unresolved IR style of this element, preserving theme token references before resolution.
    pub fn unresolved_style(&self) -> NodeStyle {
        self.element.unresolved_style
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

    pub fn background(&self) -> Option<Rgba8> {
        self.element.background(None, None)
    }

    pub fn hover_background(&self) -> Option<Rgba8> {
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
    match frame.paint(hovered_button, pressed_button) {
        Ok(result) => {
            let _ = component.commit_preparation();
            Ok(result)
        }
        Err(err) => {
            component.abandon_preparation();
            Err(err)
        }
    }
}

pub fn prepare_frame<M>(
    component: &mut LiveComponent,
    viewport: Size,
    max_frame_text_bytes: usize,
    measure_text: M,
) -> Result<PreparedFrame, String>
where
    M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
{
    prepare_frame_with_migration(
        component,
        viewport,
        max_frame_text_bytes,
        measure_text,
        None,
    )
}

pub(crate) fn prepare_frame_with_migration<M>(
    component: &mut LiveComponent,
    viewport: Size,
    max_frame_text_bytes: usize,
    mut measure_text: M,
    migration: Option<&mut MigrationContext<'_>>,
) -> Result<PreparedFrame, String>
where
    M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
{
    prepare_frame_dyn(
        component,
        viewport,
        max_frame_text_bytes,
        &mut measure_text,
        migration,
    )
}

fn prepare_frame_dyn(
    component: &mut LiveComponent,
    viewport: Size,
    max_frame_text_bytes: usize,
    measure_text: &mut MeasureTextFn<'_>,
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
            measure: measure_text,
        };
        let (root_children_specs, root_children_elems) = builder.build(&program)?;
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

        let layout_result = compute_layout(&viewport_spec, viewport, |id, width| {
            height_cache.measure_height(id, width, measure_text)
        })?;
        height_cache.finish()?;

        Ok(PreparedFrame {
            elements: root_children_elems,
            spec: viewport_spec,
            layout: layout_result,
            window_theme,
            window_background,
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
    component_id: ComponentId,
    node_id: NodeId,
    theme: Option<ThemeIdentity>,
    theme_values: ThemeValues,
    style: ResolvedNodeStyle,
    unresolved_style: NodeStyle,
    padding: (f32, f32),
    layout_style: LayoutStyle,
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
                        component_id: done.component_id,
                        node_id: done.node_id,
                        theme: done.theme,
                        theme_values: done.theme_values,
                        style: done.style,
                        unresolved_style: done.unresolved_style,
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
                            let unresolved_style = *el.style();
                            let (theme_id, theme_values) = self.active_theme(rendering)?;
                            let style = resolve_node_style(unresolved_style, &theme_values)?;
                            let is_button = kind == BuiltinElement::Button;
                            let fallback_padding = if is_button {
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
                                BuiltinElement::Column | BuiltinElement::Row => {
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
                                    layout_style.justify_content = JustifyContent::Center;
                                    layout_style.align_items = match el.align() {
                                        Some(Align::Center) => AlignItems::Center,
                                        Some(Align::End) => AlignItems::End,
                                        Some(Align::Stretch) => AlignItems::Stretch,
                                        Some(Align::Start) | None => AlignItems::Start,
                                    };
                                    containers.push(ContainerFrame {
                                        tag,
                                        component_id: owner_comp_id,
                                        node_id,
                                        theme: theme_id,
                                        theme_values,
                                        style,
                                        unresolved_style,
                                        padding: (px, py),
                                        layout_style,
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
                                        component_id: owner_comp_id,
                                        node_id,
                                        theme: theme_id,
                                        theme_values,
                                        style,
                                        unresolved_style,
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

fn emit_element<'a>(
    elem: RenderElement,
    layout: &'a LayoutNodeResult,
    hovered_button: Option<usize>,
    pressed_button: Option<usize>,
    display_list: &mut DisplayList,
    hit_buttons: &mut Vec<HitButton>,
    stack: &mut Vec<(RenderElement, &'a LayoutNodeResult)>,
) -> Result<(), String> {
    let rect = validate_rect(elem.tag, layout.rect)?;
    let style = elem.style;
    let border = style
        .border()
        .map(|b| (b.width, Color::from_rgba8(b.color.0)));
    let bg = elem
        .background(hovered_button, pressed_button)
        .map(|c| Color::from_rgba8(c.0));
    let content_rect = elem.content_rect(rect);
    let radius = elem.radius();
    let label_color = elem.label_color();
    let node = elem.node_id;
    match elem.content {
        RenderContent::Children(children) => {
            display_list.paint_box(rect, radius, bg, border);
            stack.extend(children.into_iter().zip(&layout.children).rev());
        }
        RenderContent::Label {
            text,
            font_size,
            weight,
            button,
        } => {
            if let Some(btn) = button {
                hit_buttons.push(HitButton {
                    #[cfg(test)]
                    index: btn.index,
                    owner: btn.owner,
                    node,
                    keys: btn.keys,
                    action: btn.action,
                    loop_values: btn.loop_values,
                    rect,
                });
            }
            let wrap_width = layout.unrounded_content_width.ok_or_else(|| {
                format!("element `{}` is missing its layout wrap width", elem.tag)
            })?;
            if !wrap_width.is_finite() || wrap_width < 0.0 {
                return Err(format!(
                    "element `{}` produced invalid layout wrap width ({wrap_width})",
                    elem.tag
                ));
            }
            display_list.paint_box(rect, radius, bg, border);
            display_list.push(PaintCommand::DrawText {
                rect: content_rect,
                wrap_width,
                text,
                font_size,
                weight,
                color: Color::from_rgba8(label_color.unwrap_or(elem.theme_values.text).0),
                align: TextAlign::Center,
            });
        }
    }
    Ok(())
}

/// Top-most (reverse draw order) hit test over committed buttons using half-open `Rect::contains`.
pub(crate) fn hit_test_button(buttons: &[HitButton], x: f32, y: f32) -> Option<&HitButton> {
    buttons.iter().rev().find(|b| b.rect.contains(x, y))
}

#[cfg(test)]
pub(crate) fn hit_test_buttons(buttons: &[HitButton], x: f32, y: f32) -> Option<usize> {
    hit_test_button(buttons, x, y).map(|b| b.index)
}
