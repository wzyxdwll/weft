use std::sync::Arc;

use weft_compiler::program::{
    ActionId, Align, Component, NodeId, NodeLength, NodeStyle, TypedExpr, ViewNode,
};
use weft_compiler::{BuiltinElement, PixelRange, StyleWeight, MAX_LAYOUT_DIM};
use weft_layout::{
    compute_layout, AlignItems, FlexDirection, JustifyContent, LayoutNodeResult, LayoutNodeSpec,
    LayoutStyle, Rect, Size,
};
use weft_render::{Color, DisplayList, FontWeight, PaintCommand, TextAlign};
use weft_syntax::Rgba8;

use crate::live::LiveComponent;
use crate::value::Value;

/// Maximum cumulative UTF-8 text bytes presented across all `Text` and `Button` elements in a
/// single frame (checked before text measurement / shaping, independent of component storage).
pub const DEFAULT_MAX_FRAME_TEXT_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone)]
pub struct HitButton {
    pub(crate) index: usize,
    pub(crate) rect: Rect,
    pub(crate) action: Option<ActionId>,
}

impl HitButton {
    #[cfg(feature = "test-support")]
    pub fn rect(&self) -> Rect {
        self.rect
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

pub(crate) struct RenderElement {
    tag: &'static str,
    style: NodeStyle,
    padding: (f32, f32),
    content: RenderContent,
}

pub(crate) enum RenderContent {
    Children(Vec<RenderElement>),
    Label {
        text: Arc<str>,
        font_size: f32,
        weight: FontWeight,
        button: Option<(usize, Option<ActionId>)>,
    },
}

impl RenderElement {
    fn content_rect(&self, rect: Rect) -> Rect {
        rect.inset(self.padding.0, self.padding.1)
    }

    fn background(
        &self,
        hovered_button: Option<usize>,
        pressed_button: Option<usize>,
    ) -> Option<Rgba8> {
        let RenderContent::Label {
            button: Some((index, _)),
            ..
        } = &self.content
        else {
            return self.style.bg();
        };
        let hovered = hovered_button == Some(*index);
        let neutral = if hovered && pressed_button == Some(*index) {
            64
        } else if hovered {
            96
        } else {
            80
        };
        self.style
            .hover_bg()
            .filter(|_| hovered)
            .or(self.style.bg())
            .or(Some(Rgba8([neutral, neutral, neutral, 255])))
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
}

/// Borrowed read-only view of a node inside a [`PreparedFrame`].
#[derive(Clone, Copy)]
pub struct PreparedNode<'a> {
    element: &'a RenderElement,
    spec: &'a LayoutNodeSpec,
    layout: &'a LayoutNodeResult,
}

impl PreparedFrame {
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

    pub(crate) fn button_at(&self, x: f32, y: f32) -> Option<usize> {
        fn find(
            elements: &[RenderElement],
            layouts: &[LayoutNodeResult],
            x: f32,
            y: f32,
        ) -> Option<usize> {
            // Descend in reverse paint order, including children that overflow their parent.
            elements
                .iter()
                .zip(layouts)
                .rev()
                .find_map(|(elem, layout)| match &elem.content {
                    RenderContent::Children(children) => find(children, &layout.children, x, y),
                    RenderContent::Label {
                        button: Some((index, _)),
                        ..
                    } if layout.rect.contains(x, y) => Some(*index),
                    _ => None,
                })
        }
        find(&self.elements, &self.layout.children, x, y)
    }

    pub(crate) fn paint(
        self,
        hovered_button: Option<usize>,
        pressed_button: Option<usize>,
    ) -> Result<(DisplayList, Vec<HitButton>), String> {
        let mut display_list = DisplayList::new();
        let mut hit_buttons = Vec::new();
        for (elem, res) in self.elements.into_iter().zip(&self.layout.children) {
            emit_element(
                elem,
                res,
                hovered_button,
                pressed_button,
                &mut display_list,
                &mut hit_buttons,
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
        match &self.element.content {
            RenderContent::Label { .. } => {
                Some(self.element.style.color().unwrap_or(Rgba8([255; 4])))
            }
            RenderContent::Children(_) => None,
        }
    }

    pub fn button_index(&self) -> Option<usize> {
        match &self.element.content {
            RenderContent::Label { button, .. } => button.as_ref().map(|b| b.0),
            RenderContent::Children(_) => None,
        }
    }

    pub fn style(&self) -> NodeStyle {
        self.element.style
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
    prepare_frame(component, viewport, max_frame_text_bytes, measure_text)?
        .paint(hovered_button, pressed_button)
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
    let comp = program.component(component.component_id);
    let mut builder = FrameBuilder {
        component,
        comp,
        next_button: 0,
        text_bytes: 0,
        text_limit: max_frame_text_bytes,
        measure: &mut measure_text,
    };
    let (root_children_specs, root_children_elems) = builder.children(comp.view_roots())?;

    let mut viewport_spec = LayoutNodeSpec {
        style: LayoutStyle {
            direction: FlexDirection::Column,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            fill_width: true,
            fill_height: true,
            ..Default::default()
        },
        intrinsic_size: None,
        children: root_children_specs,
    };

    let mut layout_result = compute_layout(&viewport_spec, viewport);
    if update_wrapped_heights(
        &root_children_elems,
        &mut viewport_spec.children,
        &layout_result.children,
        &mut measure_text,
    )? {
        layout_result = compute_layout(&viewport_spec, viewport);
    }

    Ok(PreparedFrame {
        elements: root_children_elems,
        spec: viewport_spec,
        layout: layout_result,
    })
}

fn update_wrapped_heights(
    elements: &[RenderElement],
    specs: &mut [LayoutNodeSpec],
    layout: &[LayoutNodeResult],
    measure: &mut impl FnMut(&str, f32, FontWeight, Option<f32>) -> Size,
) -> Result<bool, String> {
    let mut changed = false;
    for ((element, spec), node) in elements.iter().zip(specs).zip(layout) {
        match &element.content {
            RenderContent::Children(children) => {
                changed |=
                    update_wrapped_heights(children, &mut spec.children, &node.children, measure)?;
            }
            RenderContent::Label {
                text,
                font_size,
                weight,
                ..
            } => {
                let intrinsic = spec
                    .intrinsic_size
                    .as_mut()
                    .ok_or("label is missing its intrinsic size")?;
                let width = element.content_rect(node.rect).width;
                if spec.style.height.is_none() && width > 0.0 && width < intrinsic.width {
                    let wrapped = validate_measured_size(
                        element.tag,
                        measure(text, *font_size, *weight, Some(width)),
                    )?;
                    // Widths in the supported Flexbox rows and columns do not depend on
                    // height. Keep the natural width so the final layout uses this same box.
                    if wrapped.height != intrinsic.height {
                        intrinsic.height = wrapped.height;
                        changed = true;
                    }
                }
            }
        }
    }
    Ok(changed)
}

struct FrameBuilder<'a, M> {
    component: &'a mut LiveComponent,
    comp: &'a Component,
    next_button: usize,
    text_bytes: usize,
    text_limit: usize,
    measure: &'a mut M,
}

impl<M: FnMut(&str, f32, FontWeight, Option<f32>) -> Size> FrameBuilder<'_, M> {
    fn children(
        &mut self,
        nodes: &[NodeId],
    ) -> Result<(Vec<LayoutNodeSpec>, Vec<RenderElement>), String> {
        let mut layouts = Vec::with_capacity(nodes.len());
        let mut elements = Vec::with_capacity(nodes.len());
        for &node_id in nodes {
            let (layout, element) = self.prepare(self.comp.node(node_id))?;
            layouts.push(layout);
            elements.push(element);
        }
        Ok((layouts, elements))
    }

    fn prepare(&mut self, node: &ViewNode) -> Result<(LayoutNodeSpec, RenderElement), String> {
        let kind = node.element();
        let tag = kind.name();
        let style = *node.style();
        let is_button = kind == BuiltinElement::Button;
        let fallback_padding = if is_button { 8.0 } else { 0.0 };
        let px = self
            .length(tag, style.padding_x(), PixelRange::Dimension)?
            .unwrap_or(fallback_padding);
        let py = if style.padding_y() == style.padding_x() {
            px
        } else {
            self.length(tag, style.padding_y(), PixelRange::Dimension)?
                .unwrap_or(fallback_padding)
        };
        let mut layout = LayoutNodeSpec {
            style: LayoutStyle {
                padding_x: Some(px),
                padding_y: Some(py),
                width: self.length(tag, style.width(), PixelRange::Dimension)?,
                height: self.length(tag, style.height(), PixelRange::Dimension)?,
                ..Default::default()
            },
            children: Vec::new(),
            intrinsic_size: None,
        };
        let content = match kind {
            BuiltinElement::Column | BuiltinElement::Row => {
                layout.style.direction = if kind == BuiltinElement::Row {
                    FlexDirection::Row
                } else {
                    FlexDirection::Column
                };
                layout.style.gap = match node.gap() {
                    Some(expr) => self.number(tag, "gap", expr, PixelRange::Dimension)?,
                    None => 10.0,
                };
                layout.style.justify_content = JustifyContent::Center;
                layout.style.align_items = match node.align() {
                    Some(Align::Center) => AlignItems::Center,
                    Some(Align::End) => AlignItems::End,
                    Some(Align::Stretch) => AlignItems::Stretch,
                    Some(Align::Start) | None => AlignItems::Start,
                };
                let (children, elements) = self.children(node.children())?;
                layout.children = children;
                RenderContent::Children(elements)
            }
            BuiltinElement::Text | BuiltinElement::Button => {
                let expr = node
                    .label()
                    .ok_or_else(|| format!("`{tag}` requires 1 positional argument"))?;
                let text = self.component.eval(expr)?.into_arc_str();
                charge_frame_text_bytes(&mut self.text_bytes, tag, text.len(), self.text_limit)?;
                let font_size = self
                    .length(tag, style.size(), PixelRange::FontSize)?
                    .unwrap_or(16.0);
                let weight = match style.weight().unwrap_or(StyleWeight::Regular) {
                    StyleWeight::Bold => FontWeight::Bold,
                    StyleWeight::Medium => FontWeight::Medium,
                    StyleWeight::Regular => FontWeight::Regular,
                };
                layout.intrinsic_size = Some(validate_measured_size(
                    tag,
                    (self.measure)(&text, font_size, weight, None),
                )?);
                let button = is_button.then(|| {
                    let id = self.next_button;
                    self.next_button += 1;
                    (id, node.on_click())
                });
                RenderContent::Label {
                    text,
                    font_size,
                    weight,
                    button,
                }
            }
        };
        Ok((
            layout,
            RenderElement {
                tag,
                style,
                padding: (px, py),
                content,
            },
        ))
    }

    fn length(
        &mut self,
        tag: &str,
        length: Option<NodeLength>,
        range: PixelRange,
    ) -> Result<Option<f32>, String> {
        match length {
            None => Ok(None),
            Some(NodeLength::Px(px)) => Ok(Some(px)),
            Some(NodeLength::Binding(binding_id)) => {
                let binding = self
                    .comp
                    .bindings()
                    .get(binding_id.index())
                    .ok_or("missing compiled style binding")?;
                self.number(tag, binding.arg_name(), binding.expr(), range)
                    .map(Some)
            }
        }
    }

    fn number(
        &mut self,
        tag: &str,
        arg_name: &str,
        expr: &TypedExpr,
        range: PixelRange,
    ) -> Result<f32, String> {
        let value = match self.component.eval(expr)? {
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

fn emit_element(
    elem: RenderElement,
    layout: &LayoutNodeResult,
    hovered_button: Option<usize>,
    pressed_button: Option<usize>,
    display_list: &mut DisplayList,
    hit_buttons: &mut Vec<HitButton>,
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
    let radius = style.radius().unwrap_or(0.0);
    match elem.content {
        RenderContent::Children(children) => {
            display_list.paint_box(rect, radius, bg, border);
            for (child, child_layout) in children.into_iter().zip(&layout.children) {
                emit_element(
                    child,
                    child_layout,
                    hovered_button,
                    pressed_button,
                    display_list,
                    hit_buttons,
                )?;
            }
        }
        RenderContent::Label {
            text,
            font_size,
            weight,
            button,
        } => {
            if let Some((index, action)) = button {
                hit_buttons.push(HitButton {
                    index,
                    action,
                    rect,
                });
            }
            display_list.paint_box(rect, radius, bg, border);
            display_list.push(PaintCommand::DrawText {
                rect: content_rect,
                text,
                font_size,
                weight,
                color: style
                    .color()
                    .map(|c| Color::from_rgba8(c.0))
                    .unwrap_or(Color::WHITE),
                align: TextAlign::Center,
            });
        }
    }
    Ok(())
}

/// Top-most (reverse draw order) hit test over committed buttons using half-open `Rect::contains`.
pub(crate) fn hit_test_buttons(buttons: &[HitButton], x: f32, y: f32) -> Option<usize> {
    buttons
        .iter()
        .rev()
        .find(|b| b.rect.contains(x, y))
        .map(|b| b.index)
}
