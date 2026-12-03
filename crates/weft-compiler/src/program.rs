//! Validated, typed executable intermediate representation for `.wf` programs.
//!
//! An [`ExecutableProgram`] is produced by the compiler if and only if the entire reachable
//! module graph has zero diagnostics. All identifiers, types, coercions, derived dependencies,
//! actions, view selectors, static styles, and surviving style bindings are resolved here so
//! downstream hosts never interpret AST nodes.

use std::borrow::Cow;
use std::fmt::{self, Display};
use std::path::Path;
use std::sync::Arc;

use weft_syntax::{BinOp, FieldKind, Rgba8, Span};

use crate::{Border, BuiltinElement, StyleWeight, ValueType};

/// Dense identifier for a component, valid only within the one [`ExecutableProgram`] that
/// issued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ComponentId(usize);

impl ComponentId {
    pub(crate) const fn new(index: usize) -> Self {
        Self(index)
    }

    /// Zero-based dense index of this component within its owning [`ExecutableProgram`].
    pub const fn index(self) -> usize {
        self.0
    }
}

impl Display for ComponentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "c{}", self.0)
    }
}

/// Dense identifier for a component field, valid only within the one [`ExecutableProgram`]
/// (and owning [`Component`]) that issued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FieldId(usize);

impl FieldId {
    pub(crate) const fn new(index: usize) -> Self {
        Self(index)
    }

    /// Zero-based dense index of this field within its owning [`Component`].
    pub const fn index(self) -> usize {
        self.0
    }
}

impl Display for FieldId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "f{}", self.0)
    }
}

/// Dense preorder identifier for a view node, valid only within the one [`ExecutableProgram`]
/// (and owning [`Component`]) that issued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(usize);

impl NodeId {
    pub(crate) const fn new(index: usize) -> Self {
        Self(index)
    }

    /// Zero-based dense preorder index of this node within its owning [`Component`].
    pub const fn index(self) -> usize {
        self.0
    }
}

impl Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "n{}", self.0)
    }
}

/// Dense identifier for an `on_click` action block, valid only within the one
/// [`ExecutableProgram`] (and owning [`Component`]) that issued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ActionId(usize);

impl ActionId {
    pub(crate) const fn new(index: usize) -> Self {
        Self(index)
    }

    /// Zero-based dense index of this action within its owning [`Component`].
    pub const fn index(self) -> usize {
        self.0
    }
}

impl Display for ActionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a{}", self.0)
    }
}

/// Dense identifier for a surviving style-argument binding, valid only within the one
/// [`ExecutableProgram`] (and owning [`Component`]) that issued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BindingId(usize);

impl BindingId {
    pub(crate) const fn new(index: usize) -> Self {
        Self(index)
    }

    /// Zero-based dense index of this binding within its owning [`Component`].
    pub const fn index(self) -> usize {
        self.0
    }
}

impl Display for BindingId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "b{}", self.0)
    }
}

/// Validated cross-axis alignment value for container elements (`Column`, `Row`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Align {
    Start,
    Center,
    End,
    Stretch,
}

impl Align {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "start" => Some(Self::Start),
            "center" => Some(Self::Center),
            "end" => Some(Self::End),
            "stretch" => Some(Self::Stretch),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Center => "center",
            Self::End => "end",
            Self::Stretch => "stretch",
        }
    }
}

impl Display for Align {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Final resolved length slot on a [`ViewNode`]: either a static pixel value or a reference
/// to a surviving [`StyleBinding`] by its [`BindingId`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NodeLength {
    Px(f32),
    Binding(BindingId),
}

/// Final resolved style slots for one [`ViewNode`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NodeStyle {
    padding_x: Option<NodeLength>,
    padding_y: Option<NodeLength>,
    width: Option<NodeLength>,
    height: Option<NodeLength>,
    bg: Option<Rgba8>,
    hover_bg: Option<Rgba8>,
    radius: Option<f32>,
    border: Option<Border>,
    size: Option<NodeLength>,
    weight: Option<StyleWeight>,
    color: Option<Rgba8>,
}

impl NodeStyle {
    #[allow(clippy::too_many_arguments)]
    pub(crate) const fn new(
        padding_x: Option<NodeLength>,
        padding_y: Option<NodeLength>,
        width: Option<NodeLength>,
        height: Option<NodeLength>,
        bg: Option<Rgba8>,
        hover_bg: Option<Rgba8>,
        radius: Option<f32>,
        border: Option<Border>,
        size: Option<NodeLength>,
        weight: Option<StyleWeight>,
        color: Option<Rgba8>,
    ) -> Self {
        Self {
            padding_x,
            padding_y,
            width,
            height,
            bg,
            hover_bg,
            radius,
            border,
            size,
            weight,
            color,
        }
    }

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

    pub const fn border(&self) -> Option<Border> {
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
}

/// One surviving legacy named-argument style binding referenced by a [`ViewNode`]'s style.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleBinding {
    id: BindingId,
    arg_name: String,
    arg_index: usize,
    expr: TypedExpr,
    span: Span,
}

impl StyleBinding {
    pub(crate) fn new(
        id: BindingId,
        arg_name: String,
        arg_index: usize,
        expr: TypedExpr,
        span: Span,
    ) -> Self {
        Self {
            id,
            arg_name,
            arg_index,
            expr,
            span,
        }
    }

    pub const fn id(&self) -> BindingId {
        self.id
    }

    /// Source named-argument spelling (for example `"padding"` or `"width"`).
    pub fn arg_name(&self) -> &str {
        &self.arg_name
    }

    /// Original zero-based index in the element's `named_args` list before pruning.
    pub const fn arg_index(&self) -> usize {
        self.arg_index
    }

    pub const fn expr(&self) -> &TypedExpr {
        &self.expr
    }

    /// Source byte span of the named argument (for example `padding: p`).
    pub const fn span(&self) -> Span {
        self.span
    }
}

/// One part of a pre-split string template expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplatePart {
    Literal(String),
    Field { field: FieldId, span: Span },
}

/// Typed, resolved expression node carrying its static [`ValueType`] and source byte [`Span`].
#[derive(Debug, Clone, PartialEq)]
pub struct TypedExpr {
    ty: ValueType,
    span: Span,
    kind: TypedExprKind,
}

impl TypedExpr {
    pub(crate) const fn new(ty: ValueType, span: Span, kind: TypedExprKind) -> Self {
        Self { ty, span, kind }
    }

    pub const fn ty(&self) -> ValueType {
        self.ty
    }

    pub const fn span(&self) -> Span {
        self.span
    }

    pub const fn kind(&self) -> &TypedExprKind {
        &self.kind
    }
}

/// Kind of a resolved [`TypedExpr`].
#[derive(Debug, Clone, PartialEq)]
pub enum TypedExprKind {
    Int(i64),
    Float(f64),
    Bool(bool),
    String(String),
    FieldRead(FieldId),
    Binary {
        op: BinOp,
        lhs: Box<TypedExpr>,
        rhs: Box<TypedExpr>,
    },
    Template(Vec<TemplatePart>),
    IntToFloat(Box<TypedExpr>),
}

/// One state-field assignment inside an [`Action`].
#[derive(Debug, Clone, PartialEq)]
pub struct Assignment {
    target: FieldId,
    target_span: Span,
    value: TypedExpr,
    span: Span,
}

impl Assignment {
    pub(crate) const fn new(
        target: FieldId,
        target_span: Span,
        value: TypedExpr,
        span: Span,
    ) -> Self {
        Self {
            target,
            target_span,
            value,
            span,
        }
    }

    /// Target `state` field written by this assignment.
    pub const fn target(&self) -> FieldId {
        self.target
    }

    /// Byte span of the assignment target identifier.
    pub const fn target_span(&self) -> Span {
        self.target_span
    }

    /// Typed right-hand side expression (wrapped in [`TypedExprKind::IntToFloat`] when coercing).
    pub const fn value(&self) -> &TypedExpr {
        &self.value
    }

    /// Byte span of the full assignment statement.
    pub const fn span(&self) -> Span {
        self.span
    }
}

/// Lowered `on_click` action block containing assignments in source order.
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    id: ActionId,
    assignments: Vec<Assignment>,
    span: Span,
}

impl Action {
    pub(crate) fn new(id: ActionId, assignments: Vec<Assignment>, span: Span) -> Self {
        Self {
            id,
            assignments,
            span,
        }
    }

    pub const fn id(&self) -> ActionId {
        self.id
    }

    pub fn assignments(&self) -> &[Assignment] {
        &self.assignments
    }

    pub const fn span(&self) -> Span {
        self.span
    }
}

/// Lowered view tree node with preorder [`NodeId`], resolved style, and per-frame expressions.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewNode {
    id: NodeId,
    element: BuiltinElement,
    selector: String,
    span: Span,
    style: NodeStyle,
    align: Option<Align>,
    gap: Option<TypedExpr>,
    label: Option<TypedExpr>,
    on_click: Option<ActionId>,
    children: Vec<NodeId>,
    bindings: Vec<BindingId>,
}

impl ViewNode {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        id: NodeId,
        element: BuiltinElement,
        selector: String,
        span: Span,
        style: NodeStyle,
        align: Option<Align>,
        gap: Option<TypedExpr>,
        label: Option<TypedExpr>,
        on_click: Option<ActionId>,
        children: Vec<NodeId>,
        bindings: Vec<BindingId>,
    ) -> Self {
        Self {
            id,
            element,
            selector,
            span,
            style,
            align,
            gap,
            label,
            on_click,
            children,
            bindings,
        }
    }

    pub(crate) fn set_children(&mut self, children: Vec<NodeId>) {
        self.children = children;
    }

    pub const fn id(&self) -> NodeId {
        self.id
    }

    pub const fn element(&self) -> BuiltinElement {
        self.element
    }

    /// Current-revision selector matching `weft snapshot` (for example `"view[0].3.2"`).
    pub fn selector(&self) -> &str {
        &self.selector
    }

    pub const fn span(&self) -> Span {
        self.span
    }

    pub const fn style(&self) -> &NodeStyle {
        &self.style
    }

    pub const fn align(&self) -> Option<Align> {
        self.align
    }

    pub const fn gap(&self) -> Option<&TypedExpr> {
        self.gap.as_ref()
    }

    pub const fn label(&self) -> Option<&TypedExpr> {
        self.label.as_ref()
    }

    pub const fn on_click(&self) -> Option<ActionId> {
        self.on_click
    }

    pub fn children(&self) -> &[NodeId] {
        &self.children
    }

    /// Surviving style-argument bindings referenced by this node's [`NodeStyle`].
    pub fn bindings(&self) -> &[BindingId] {
        &self.bindings
    }
}

/// Lowered reactive field (`prop`, `state`, or `derived`) with its resolved type.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    id: FieldId,
    name: String,
    kind: FieldKind,
    ty: ValueType,
    init: Option<TypedExpr>,
    derived_deps: Vec<FieldId>,
    span: Span,
}

impl Field {
    pub(crate) fn new(
        id: FieldId,
        name: String,
        kind: FieldKind,
        ty: ValueType,
        init: Option<TypedExpr>,
        derived_deps: Vec<FieldId>,
        span: Span,
    ) -> Self {
        Self {
            id,
            name,
            kind,
            ty,
            init,
            derived_deps,
            span,
        }
    }

    pub const fn id(&self) -> FieldId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub const fn kind(&self) -> FieldKind {
        self.kind
    }

    pub const fn ty(&self) -> ValueType {
        self.ty
    }

    /// Optional typed initializer; `None` means the typed default value for [`Field::ty`].
    pub const fn init(&self) -> Option<&TypedExpr> {
        self.init.as_ref()
    }

    /// Direct reactive dependencies for a `derived` field (empty for `prop` and `state`).
    pub fn derived_deps(&self) -> &[FieldId] {
        &self.derived_deps
    }

    pub const fn span(&self) -> Span {
        self.span
    }
}

/// Lowered component from the entry module, owning all fields, actions, bindings, and view nodes.
#[derive(Debug, Clone, PartialEq)]
pub struct Component {
    id: ComponentId,
    name: String,
    file: Option<Arc<Path>>,
    span: Span,
    fields: Vec<Field>,
    init_order: Vec<FieldId>,
    derived_order: Vec<FieldId>,
    actions: Vec<Action>,
    bindings: Vec<StyleBinding>,
    nodes: Vec<ViewNode>,
    view_roots: Vec<NodeId>,
}

impl Component {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        id: ComponentId,
        name: String,
        file: Option<Arc<Path>>,
        span: Span,
        fields: Vec<Field>,
        init_order: Vec<FieldId>,
        derived_order: Vec<FieldId>,
        actions: Vec<Action>,
        bindings: Vec<StyleBinding>,
        nodes: Vec<ViewNode>,
        view_roots: Vec<NodeId>,
    ) -> Self {
        Self {
            id,
            name,
            file,
            span,
            fields,
            init_order,
            derived_order,
            actions,
            bindings,
            nodes,
            view_roots,
        }
    }

    pub const fn id(&self) -> ComponentId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Owning entry module path when analyzed through a module resolver, or `None` for
    /// single-buffer source analysis.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    pub const fn span(&self) -> Span {
        self.span
    }

    /// All fields in declaration source order, indexed by [`FieldId`].
    pub fn fields(&self) -> &[Field] {
        &self.fields
    }

    /// Look up a field by an id issued by this component.
    pub fn field(&self, id: FieldId) -> &Field {
        &self.fields[id.index()]
    }

    /// Interleaved `prop` and `state` field ids in source initialization order.
    pub fn init_order(&self) -> &[FieldId] {
        &self.init_order
    }

    /// `derived` field ids in dependency-first topological evaluation order.
    pub fn derived_order(&self) -> &[FieldId] {
        &self.derived_order
    }

    /// Direct reactive dependency ids for a field (non-empty only for `derived` fields).
    pub fn derived_deps(&self, id: FieldId) -> &[FieldId] {
        self.field(id).derived_deps()
    }

    /// All lowered `on_click` actions, indexed by [`ActionId`].
    pub fn actions(&self) -> &[Action] {
        &self.actions
    }

    /// Look up an action by an id issued by this component.
    pub fn action(&self, id: ActionId) -> &Action {
        &self.actions[id.index()]
    }

    /// All surviving style-argument bindings, indexed by [`BindingId`].
    pub fn bindings(&self) -> &[StyleBinding] {
        &self.bindings
    }

    /// Look up a surviving style binding by an id issued by this component.
    pub fn binding(&self, id: BindingId) -> &StyleBinding {
        &self.bindings[id.index()]
    }

    /// All view nodes in AST preorder, indexed by [`NodeId`].
    pub fn nodes(&self) -> &[ViewNode] {
        &self.nodes
    }

    /// Look up a view node by an id issued by this component.
    pub fn node(&self, id: NodeId) -> &ViewNode {
        &self.nodes[id.index()]
    }

    /// Ordered root node ids of the component's `view` block (`view[0]`, `view[1]`, ...).
    pub fn view_roots(&self) -> &[NodeId] {
        &self.view_roots
    }
}

/// Validated, self-contained executable program produced only for an error-free `.wf` graph.
///
/// This type has no public constructor and does not implement [`Default`]; it can be obtained
/// only from `weft-compiler` analysis entry points when `diagnostics.is_empty()`.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecutableProgram {
    entry_file: Option<Arc<Path>>,
    components: Vec<Component>,
}

impl ExecutableProgram {
    pub(crate) fn new(entry_file: Option<Arc<Path>>, components: Vec<Component>) -> Self {
        Self {
            entry_file,
            components,
        }
    }

    /// Root-relative entry path when analyzed through a module resolver, or `None` for
    /// single-buffer source analysis.
    pub fn entry_file(&self) -> Option<&Path> {
        self.entry_file.as_deref()
    }

    /// Entry-module components in source order, indexed by [`ComponentId`].
    pub fn components(&self) -> &[Component] {
        &self.components
    }

    /// Look up a component by an id issued by this program.
    pub fn component(&self, id: ComponentId) -> &Component {
        &self.components[id.index()]
    }

    /// The first entry component, matching today's runnable-component selection rule, or `None`
    /// for a style-only entry module.
    pub fn runnable_component(&self) -> Option<ComponentId> {
        (!self.components.is_empty()).then_some(ComponentId::new(0))
    }
}

fn format_path(path: &Path) -> Cow<'_, str> {
    let text = path.to_string_lossy();
    if std::path::MAIN_SEPARATOR != '/' && text.contains(std::path::MAIN_SEPARATOR) {
        text.replace(std::path::MAIN_SEPARATOR, "/").into()
    } else {
        text
    }
}

fn write_span(f: &mut fmt::Formatter<'_>, span: Span) -> fmt::Result {
    write!(f, "@{}..{}", span.start, span.end)
}

fn write_color(f: &mut fmt::Formatter<'_>, color: Rgba8) -> fmt::Result {
    let [r, g, b, a] = color.0;
    write!(f, "#{r:02x}{g:02x}{b:02x}{a:02x}")
}

fn write_f32(f: &mut fmt::Formatter<'_>, value: f32) -> fmt::Result {
    let normalized = if value == 0.0 { 0.0 } else { value };
    write!(f, "{normalized}")
}

fn write_f64_literal(f: &mut fmt::Formatter<'_>, value: f64) -> fmt::Result {
    let normalized = if value == 0.0 { 0.0 } else { value };
    let text = normalized.to_string();
    f.write_str(&text)?;
    if !text.contains('.') && !text.contains('e') && !text.contains('E') {
        f.write_str(".0")?;
    }
    Ok(())
}

fn write_quoted(f: &mut fmt::Formatter<'_>, text: &str) -> fmt::Result {
    f.write_str("\"")?;
    let mut from = 0;
    for (i, ch) in text.char_indices() {
        let escape = match ch {
            '"' => "\\\"",
            '\\' => "\\\\",
            '\n' => "\\n",
            '\r' => "\\r",
            '\t' => "\\t",
            '\0'..='\x1f' => "",
            _ => continue,
        };
        f.write_str(&text[from..i])?;
        if escape.is_empty() {
            write!(f, "\\u{:04x}", u32::from(ch))?;
        } else {
            f.write_str(escape)?;
        }
        from = i + ch.len_utf8();
    }
    f.write_str(&text[from..])?;
    f.write_str("\"")
}

fn field_kind_label(kind: FieldKind) -> &'static str {
    match kind {
        FieldKind::Prop => "prop",
        FieldKind::State => "state",
        FieldKind::Derived => "derived",
    }
}

fn bin_op_symbol(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
    }
}

fn write_typed_expr(f: &mut fmt::Formatter<'_>, expr: &TypedExpr) -> fmt::Result {
    match expr.kind() {
        TypedExprKind::Int(v) => write!(f, "{v}")?,
        TypedExprKind::Float(v) => write_f64_literal(f, *v)?,
        TypedExprKind::Bool(v) => write!(f, "{v}")?,
        TypedExprKind::String(s) => write_quoted(f, s)?,
        TypedExprKind::FieldRead(id) => write!(f, "{id}")?,
        TypedExprKind::Binary { op, lhs, rhs } => {
            f.write_str("(")?;
            write_typed_expr(f, lhs)?;
            write!(f, " {} ", bin_op_symbol(*op))?;
            write_typed_expr(f, rhs)?;
            f.write_str(")")?;
        }
        TypedExprKind::Template(parts) => {
            f.write_str("template([")?;
            for (idx, part) in parts.iter().enumerate() {
                if idx > 0 {
                    f.write_str(", ")?;
                }
                match part {
                    TemplatePart::Literal(lit) => write_quoted(f, lit)?,
                    TemplatePart::Field { field, span } => {
                        write!(f, "{field}")?;
                        write_span(f, *span)?;
                    }
                }
            }
            f.write_str("])")?;
        }
        TypedExprKind::IntToFloat(inner) => {
            f.write_str("int_to_float(")?;
            write_typed_expr(f, inner)?;
            f.write_str(")")?;
        }
    }
    write!(f, ":{}", expr.ty().label())?;
    write_span(f, expr.span())
}

fn write_length_slot(
    f: &mut fmt::Formatter<'_>,
    name: &str,
    value: Option<NodeLength>,
    first: &mut bool,
) -> fmt::Result {
    let Some(value) = value else {
        return Ok(());
    };
    if !*first {
        f.write_str(", ")?;
    }
    *first = false;
    write!(f, "{name}=")?;
    match value {
        NodeLength::Px(px) => write_f32(f, px),
        NodeLength::Binding(id) => write!(f, "{id}"),
    }
}

fn write_node_style(f: &mut fmt::Formatter<'_>, style: &NodeStyle) -> fmt::Result {
    f.write_str("style={")?;
    let mut first = true;
    write_length_slot(f, "padding_x", style.padding_x(), &mut first)?;
    write_length_slot(f, "padding_y", style.padding_y(), &mut first)?;
    write_length_slot(f, "width", style.width(), &mut first)?;
    write_length_slot(f, "height", style.height(), &mut first)?;
    if let Some(bg) = style.bg() {
        if !first {
            f.write_str(", ")?;
        }
        first = false;
        f.write_str("bg=")?;
        write_color(f, bg)?;
    }
    if let Some(hover_bg) = style.hover_bg() {
        if !first {
            f.write_str(", ")?;
        }
        first = false;
        f.write_str("hover_bg=")?;
        write_color(f, hover_bg)?;
    }
    if let Some(radius) = style.radius() {
        if !first {
            f.write_str(", ")?;
        }
        first = false;
        f.write_str("radius=")?;
        write_f32(f, radius)?;
    }
    if let Some(border) = style.border() {
        if !first {
            f.write_str(", ")?;
        }
        first = false;
        f.write_str("border=(")?;
        write_f32(f, border.width)?;
        f.write_str(", ")?;
        write_color(f, border.color)?;
        f.write_str(")")?;
    }
    write_length_slot(f, "size", style.size(), &mut first)?;
    if let Some(weight) = style.weight() {
        if !first {
            f.write_str(", ")?;
        }
        first = false;
        write!(f, "weight={}", weight.label())?;
    }
    if let Some(color) = style.color() {
        if !first {
            f.write_str(", ")?;
        }
        f.write_str("color=")?;
        write_color(f, color)?;
    }
    f.write_str("}")
}

fn write_node_tree(
    f: &mut fmt::Formatter<'_>,
    comp: &Component,
    node_id: NodeId,
    depth: usize,
) -> fmt::Result {
    let node = comp.node(node_id);
    f.write_str("\n")?;
    for _ in 0..depth {
        f.write_str("  ")?;
    }
    write!(
        f,
        "node {} {} {} ",
        node.id(),
        node.selector(),
        node.element().name()
    )?;
    write_span(f, node.span())?;
    if let Some(label) = node.label() {
        f.write_str(" label=")?;
        write_typed_expr(f, label)?;
    }
    if let Some(align) = node.align() {
        write!(f, " align={align}")?;
    }
    if let Some(gap) = node.gap() {
        f.write_str(" gap=")?;
        write_typed_expr(f, gap)?;
    }
    if let Some(action_id) = node.on_click() {
        write!(f, " on_click={action_id}")?;
    }
    f.write_str(" ")?;
    write_node_style(f, node.style())?;
    if !node.bindings().is_empty() {
        f.write_str(" bindings=[")?;
        for (idx, &binding_id) in node.bindings().iter().enumerate() {
            if idx > 0 {
                f.write_str(", ")?;
            }
            let binding = comp.binding(binding_id);
            write!(
                f,
                "{}(arg#{} {} ",
                binding.id(),
                binding.arg_index(),
                binding.arg_name()
            )?;
            write_span(f, binding.span())?;
            f.write_str(" = ")?;
            write_typed_expr(f, binding.expr())?;
            f.write_str(")")?;
        }
        f.write_str("]")?;
    }
    for &child_id in node.children() {
        write_node_tree(f, comp, child_id, depth + 1)?;
    }
    Ok(())
}

impl Display for ExecutableProgram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("program")?;
        if let Some(file) = self.entry_file() {
            write!(f, " file={}", format_path(file))?;
        }
        match self.runnable_component() {
            Some(id) => write!(f, " runnable={id}")?,
            None => f.write_str(" runnable=none")?,
        }
        for comp in &self.components {
            write!(f, "\ncomponent {} {} ", comp.id(), comp.name())?;
            write_span(f, comp.span())?;
            for field in comp.fields() {
                write!(
                    f,
                    "\n  field {} {} {}: {} ",
                    field.id(),
                    field_kind_label(field.kind()),
                    field.name(),
                    field.ty().label()
                )?;
                write_span(f, field.span())?;
                if field.kind() == FieldKind::Derived {
                    f.write_str(" deps=[")?;
                    for (idx, dep) in field.derived_deps().iter().enumerate() {
                        if idx > 0 {
                            f.write_str(", ")?;
                        }
                        write!(f, "{dep}")?;
                    }
                    f.write_str("]")?;
                }
                match field.init() {
                    Some(init) => {
                        f.write_str(" = ")?;
                        write_typed_expr(f, init)?;
                    }
                    None => f.write_str(" = default")?,
                }
            }
            f.write_str("\n  derived_order [")?;
            for (idx, id) in comp.derived_order().iter().enumerate() {
                if idx > 0 {
                    f.write_str(", ")?;
                }
                write!(f, "{id}")?;
            }
            f.write_str("]")?;
            for action in comp.actions() {
                write!(f, "\n  action {} ", action.id())?;
                write_span(f, action.span())?;
                f.write_str(" [")?;
                for (idx, assign) in action.assignments().iter().enumerate() {
                    if idx > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{} = ", assign.target())?;
                    write_typed_expr(f, assign.value())?;
                    f.write_str(" ")?;
                    write_span(f, assign.span())?;
                }
                f.write_str("]")?;
            }
            for &root_id in comp.view_roots() {
                write_node_tree(f, comp, root_id, 1)?;
            }
        }
        Ok(())
    }
}
