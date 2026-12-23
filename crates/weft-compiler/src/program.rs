//! Validated, typed executable intermediate representation for `.wf` programs.
//!
//! An [`ExecutableProgram`] is produced by the compiler if and only if the entire reachable
//! module graph has zero diagnostics. All identifiers, types, coercions, derived dependencies,
//! actions, view selectors, static styles, and surviving style bindings are resolved here so
//! downstream hosts never interpret AST nodes.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::{self, Display};
use std::path::Path;
use std::sync::Arc;

use weft_syntax::{BinOp, CompareOp, FieldKind, LogicOp, Rgba8, Span, UnaryOp};

use crate::theme::{ThemeToken, ThemeTokenValue, ThemeValues};
use crate::types::{RecordId, TypeTable};
use crate::{
    Border, BuiltinElement, ResolvedStyle, StyleColor, StyleFill, StyleGradientKind, StyleLength,
    StyleNumber, StyleShadow, StyleWeight, ValueType,
};

/// Dense identifier for a context declaration, valid only within the one [`ExecutableProgram`]
/// that issued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContextId(usize);

impl ContextId {
    pub(crate) const fn new(index: usize) -> Self {
        Self(index)
    }

    /// Zero-based dense index of this context within its owning [`ExecutableProgram`].
    pub const fn index(self) -> usize {
        self.0
    }
}

impl Display for ContextId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "x{}", self.0)
    }
}

/// Lowered file-level `context` declaration in an [`ExecutableProgram`].
#[derive(Debug, Clone, PartialEq)]
pub struct Context {
    id: ContextId,
    name: String,
    file: Option<Arc<Path>>,
    public: bool,
    ty: ValueType,
    default: Option<TypedExpr>,
    span: Span,
}

impl Context {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        id: ContextId,
        name: String,
        file: Option<Arc<Path>>,
        public: bool,
        ty: ValueType,
        default: Option<TypedExpr>,
        span: Span,
    ) -> Self {
        Self {
            id,
            name,
            file,
            public,
            ty,
            default,
            span,
        }
    }

    pub const fn id(&self) -> ContextId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Root-relative defining file, or `None` for single-buffer source analysis.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    pub const fn is_public(&self) -> bool {
        self.public
    }

    pub const fn ty(&self) -> ValueType {
        self.ty
    }

    /// Optional lowered constant default expression; `None` means the default value of
    /// [`Context::ty`].
    pub const fn default(&self) -> Option<&TypedExpr> {
        self.default.as_ref()
    }

    pub const fn span(&self) -> Span {
        self.span
    }
}

/// Lowered `provide name = expr` member of a [`Component`].
#[derive(Debug, Clone, PartialEq)]
pub struct Provide {
    context: ContextId,
    expr: TypedExpr,
    span: Span,
}

impl Provide {
    pub(crate) const fn new(context: ContextId, expr: TypedExpr, span: Span) -> Self {
        Self {
            context,
            expr,
            span,
        }
    }

    pub const fn context(&self) -> ContextId {
        self.context
    }

    pub const fn expr(&self) -> &TypedExpr {
        &self.expr
    }

    pub const fn span(&self) -> Span {
        self.span
    }
}

/// Dense identifier for a theme declaration, valid only within the one [`ExecutableProgram`]
/// that issued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ThemeId(usize);

impl ThemeId {
    pub(crate) const fn new(index: usize) -> Self {
        Self(index)
    }

    /// Zero-based dense index of this theme within its owning [`ExecutableProgram`].
    pub const fn index(self) -> usize {
        self.0
    }
}

impl Display for ThemeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "t{}", self.0)
    }
}

/// One lowered `token: value` entry of a [`Theme`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemeEntry {
    token: ThemeToken,
    value: ThemeTokenValue,
    span: Span,
}

impl ThemeEntry {
    pub(crate) const fn new(token: ThemeToken, value: ThemeTokenValue, span: Span) -> Self {
        Self { token, value, span }
    }

    pub const fn token(&self) -> ThemeToken {
        self.token
    }

    pub const fn value(&self) -> ThemeTokenValue {
        self.value
    }

    pub const fn span(&self) -> Span {
        self.span
    }
}

/// Lowered file-level `theme` declaration in an [`ExecutableProgram`].
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    id: ThemeId,
    name: String,
    file: Option<Arc<Path>>,
    public: bool,
    entries: Vec<ThemeEntry>,
    values: ThemeValues,
    span: Span,
}

impl Theme {
    pub(crate) fn new(
        id: ThemeId,
        name: String,
        file: Option<Arc<Path>>,
        public: bool,
        entries: Vec<ThemeEntry>,
        values: ThemeValues,
        span: Span,
    ) -> Self {
        Self {
            id,
            name,
            file,
            public,
            entries,
            values,
            span,
        }
    }

    pub const fn id(&self) -> ThemeId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Root-relative defining file, or `None` for single-buffer source analysis.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    /// Shared defining file path for engine theme identities.
    pub fn file_arc(&self) -> Option<&Arc<Path>> {
        self.file.as_ref()
    }

    pub const fn is_public(&self) -> bool {
        self.public
    }

    pub fn entries(&self) -> &[ThemeEntry] {
        &self.entries
    }

    /// Complete set of resolved token values for this theme (built-in defaults with declared
    /// entries applied).
    pub const fn values(&self) -> &ThemeValues {
        &self.values
    }

    pub const fn span(&self) -> Span {
        self.span
    }
}

/// Lowered `theme = expr` member of a [`Component`].
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeMember {
    expr: TypedExpr,
    deps: Vec<FieldId>,
    span: Span,
}

impl ThemeMember {
    pub(crate) fn new(expr: TypedExpr, deps: Vec<FieldId>, span: Span) -> Self {
        Self { expr, deps, span }
    }

    pub const fn expr(&self) -> &TypedExpr {
        &self.expr
    }

    /// Direct reactive field dependencies read by [`Self::expr`].
    pub fn deps(&self) -> &[FieldId] {
        &self.deps
    }

    pub const fn span(&self) -> Span {
        self.span
    }
}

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

/// Dense identifier for a lowered action, valid only within the one [`ExecutableProgram`]
/// (and owning [`Component`]) that issued it.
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

/// Dense identifier for a parameter of a lowered [`Action`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ParamId(usize);

impl ParamId {
    pub(crate) const fn new(index: usize) -> Self {
        Self(index)
    }

    /// Zero-based dense index of this parameter within its owning [`Action`].
    pub const fn index(self) -> usize {
        self.0
    }
}

impl Display for ParamId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "p{}", self.0)
    }
}

/// Dense identifier for a `for` loop variable (`item` or `index`), valid only within the one
/// [`ExecutableProgram`] (and owning [`Component`]) that issued it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LoopVarId(usize);

impl LoopVarId {
    pub(crate) const fn new(index: usize) -> Self {
        Self(index)
    }

    /// Zero-based dense index of this loop variable within its owning [`Component`].
    pub const fn index(self) -> usize {
        self.0
    }
}

impl Display for LoopVarId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "l{}", self.0)
    }
}

/// One lowered loop variable (`item` or `index`) declared by a [`ForViewNode`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopVar {
    id: LoopVarId,
    name: String,
    ty: ValueType,
    span: Span,
}

impl LoopVar {
    pub(crate) fn new(id: LoopVarId, name: String, ty: ValueType, span: Span) -> Self {
        Self { id, name, ty, span }
    }

    pub const fn id(&self) -> LoopVarId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub const fn ty(&self) -> ValueType {
        self.ty
    }

    pub const fn span(&self) -> Span {
        self.span
    }
}

/// Validated cross-axis alignment value for container elements (`Column`, `Row`, `ScrollView`).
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

/// Final resolved length slot on a [`ViewNode`]: a static pixel value, a theme token reference,
/// or a reference to a surviving [`StyleBinding`] by its [`BindingId`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NodeLength {
    Px(f32),
    Token(ThemeToken),
    Binding(BindingId),
}

/// Final resolved style slots for one [`ViewNode`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct NodeStyle {
    padding_x: Option<NodeLength>,
    padding_y: Option<NodeLength>,
    width: Option<NodeLength>,
    height: Option<NodeLength>,
    bg: Option<StyleFill>,
    hover_bg: Option<StyleFill>,
    radius: Option<StyleNumber>,
    border: Option<Border>,
    size: Option<NodeLength>,
    weight: Option<StyleWeight>,
    color: Option<StyleColor>,
    grow: Option<StyleNumber>,
    shrink: Option<StyleNumber>,
    min_width: Option<StyleNumber>,
    max_width: Option<StyleNumber>,
    min_height: Option<StyleNumber>,
    max_height: Option<StyleNumber>,
    opacity: Option<StyleNumber>,
    clip: Option<bool>,
    shadow: Option<StyleShadow>,
}

impl NodeStyle {
    #[allow(clippy::too_many_arguments)]
    pub(crate) const fn new(
        padding_x: Option<NodeLength>,
        padding_y: Option<NodeLength>,
        width: Option<NodeLength>,
        height: Option<NodeLength>,
        bg: Option<StyleFill>,
        hover_bg: Option<StyleFill>,
        radius: Option<StyleNumber>,
        border: Option<Border>,
        size: Option<NodeLength>,
        weight: Option<StyleWeight>,
        color: Option<StyleColor>,
        grow: Option<StyleNumber>,
        shrink: Option<StyleNumber>,
        min_width: Option<StyleNumber>,
        max_width: Option<StyleNumber>,
        min_height: Option<StyleNumber>,
        max_height: Option<StyleNumber>,
        opacity: Option<StyleNumber>,
        clip: Option<bool>,
        shadow: Option<StyleShadow>,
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
            grow,
            shrink,
            min_width,
            max_width,
            min_height,
            max_height,
            opacity,
            clip,
            shadow,
        }
    }

    pub(crate) fn from_static(style: ResolvedStyle) -> Self {
        let map = |slot: Option<StyleLength>| match slot {
            None => None,
            Some(StyleLength::Px(px)) => Some(NodeLength::Px(px)),
            Some(StyleLength::Token(token)) => Some(NodeLength::Token(token)),
            Some(StyleLength::Argument(_)) => {
                unreachable!("static style layers cannot carry named argument lengths")
            }
        };
        let ResolvedStyle {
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
            grow,
            shrink,
            min_width,
            max_width,
            min_height,
            max_height,
            opacity,
            clip,
            shadow,
        } = style;
        Self::new(
            map(padding_x),
            map(padding_y),
            map(width),
            map(height),
            bg,
            hover_bg,
            radius,
            border,
            map(size),
            weight,
            color,
            grow,
            shrink,
            min_width,
            max_width,
            min_height,
            max_height,
            opacity,
            clip,
            shadow,
        )
    }

    /// Overlay every `Some` slot of `next` onto `self`, matching `ResolvedStyle::overlay` slot
    /// for slot.
    pub fn overlay(&mut self, next: Self) {
        let Self {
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
            grow,
            shrink,
            min_width,
            max_width,
            min_height,
            max_height,
            opacity,
            clip,
            shadow,
        } = next;
        self.padding_x = padding_x.or(self.padding_x);
        self.padding_y = padding_y.or(self.padding_y);
        self.width = width.or(self.width);
        self.height = height.or(self.height);
        self.bg = bg.or(self.bg);
        self.hover_bg = hover_bg.or(self.hover_bg);
        self.radius = radius.or(self.radius);
        self.border = border.or(self.border);
        self.size = size.or(self.size);
        self.weight = weight.or(self.weight);
        self.color = color.or(self.color);
        self.grow = grow.or(self.grow);
        self.shrink = shrink.or(self.shrink);
        self.min_width = min_width.or(self.min_width);
        self.max_width = max_width.or(self.max_width);
        self.min_height = min_height.or(self.min_height);
        self.max_height = max_height.or(self.max_height);
        self.opacity = opacity.or(self.opacity);
        self.clip = clip.or(self.clip);
        self.shadow = shadow.or(self.shadow);
    }

    /// Returns `true` when every style slot is `None`.
    pub const fn is_empty(&self) -> bool {
        let Self {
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
            grow,
            shrink,
            min_width,
            max_width,
            min_height,
            max_height,
            opacity,
            clip,
            shadow,
        } = *self;
        padding_x.is_none()
            && padding_y.is_none()
            && width.is_none()
            && height.is_none()
            && bg.is_none()
            && hover_bg.is_none()
            && radius.is_none()
            && border.is_none()
            && size.is_none()
            && weight.is_none()
            && color.is_none()
            && grow.is_none()
            && shrink.is_none()
            && min_width.is_none()
            && max_width.is_none()
            && min_height.is_none()
            && max_height.is_none()
            && opacity.is_none()
            && clip.is_none()
            && shadow.is_none()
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

    pub const fn bg(&self) -> Option<StyleFill> {
        self.bg
    }

    pub const fn hover_bg(&self) -> Option<StyleFill> {
        self.hover_bg
    }

    pub const fn radius(&self) -> Option<StyleNumber> {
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

    pub const fn color(&self) -> Option<StyleColor> {
        self.color
    }

    pub const fn grow(&self) -> Option<StyleNumber> {
        self.grow
    }

    pub const fn shrink(&self) -> Option<StyleNumber> {
        self.shrink
    }

    pub const fn min_width(&self) -> Option<StyleNumber> {
        self.min_width
    }

    pub const fn max_width(&self) -> Option<StyleNumber> {
        self.max_width
    }

    pub const fn min_height(&self) -> Option<StyleNumber> {
        self.min_height
    }

    pub const fn max_height(&self) -> Option<StyleNumber> {
        self.max_height
    }

    pub const fn opacity(&self) -> Option<StyleNumber> {
        self.opacity
    }

    pub const fn clip(&self) -> Option<bool> {
        self.clip
    }

    pub const fn shadow(&self) -> Option<StyleShadow> {
        self.shadow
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
    Param { param: ParamId, span: Span },
    Loop { var: LoopVarId, span: Span },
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

/// One `if` or `else if` branch of a conditional expression ([`TypedIfExpr`]).
#[derive(Debug, Clone, PartialEq)]
pub struct TypedIfBranch {
    condition: TypedExpr,
    value: TypedExpr,
}

impl TypedIfBranch {
    pub(crate) const fn new(condition: TypedExpr, value: TypedExpr) -> Self {
        Self { condition, value }
    }

    pub const fn condition(&self) -> &TypedExpr {
        &self.condition
    }

    pub const fn value(&self) -> &TypedExpr {
        &self.value
    }
}

/// Flat representation of a conditional expression, boxed in [`TypedExprKind`].
#[derive(Debug, Clone, PartialEq)]
pub struct TypedIfExpr {
    branches: Vec<TypedIfBranch>,
    else_value: TypedExpr,
}

impl TypedIfExpr {
    pub(crate) const fn new(branches: Vec<TypedIfBranch>, else_value: TypedExpr) -> Self {
        Self {
            branches,
            else_value,
        }
    }

    pub fn branches(&self) -> &[TypedIfBranch] {
        &self.branches
    }

    pub const fn else_value(&self) -> &TypedExpr {
        &self.else_value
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
    ParamRead(ParamId),
    LoopRead(LoopVarId),
    /// Reference to a declared or imported theme value.
    Theme(ThemeId),
    Binary {
        op: BinOp,
        lhs: Box<TypedExpr>,
        rhs: Box<TypedExpr>,
    },
    /// Prefix `-` over `int` or `float`, or `!` over `bool`; the result has the operand's type.
    Unary {
        op: UnaryOp,
        operand: Box<TypedExpr>,
    },
    /// Comparison producing `bool`. Operands keep their own types: a mixed `int`/`float`
    /// comparison carries no [`TypedExprKind::IntToFloat`] node, the engine promotes the `int`.
    Compare {
        op: CompareOp,
        lhs: Box<TypedExpr>,
        rhs: Box<TypedExpr>,
    },
    /// Short-circuiting `&&` / `||` over two `bool` operands.
    Logical {
        op: LogicOp,
        lhs: Box<TypedExpr>,
        rhs: Box<TypedExpr>,
    },
    Template(Vec<TemplatePart>),
    IntToFloat(Box<TypedExpr>),
    /// `[a, b, c]`. Each element already has the list's element type.
    List(Vec<TypedExpr>),
    /// `Name(field: value, ...)`. `fields` holds the supplied arguments in source order as
    /// `(field index, value)`; every other field takes its default, which the engine evaluated
    /// once for the program generation.
    Record {
        record: RecordId,
        fields: Vec<(usize, TypedExpr)>,
    },
    /// `target.name`, resolved to the field's declaration index.
    FieldGet {
        target: Box<TypedExpr>,
        index: usize,
    },
    /// `base.with(field: value, ...)`: a copy of `base` with the listed fields replaced.
    RecordWith {
        base: Box<TypedExpr>,
        fields: Vec<(usize, TypedExpr)>,
    },
    /// `list.len()`.
    ListLen(Box<TypedExpr>),
    /// `list.append(item)`.
    ListAppend {
        list: Box<TypedExpr>,
        item: Box<TypedExpr>,
    },
    /// `list.remove_at(index)`.
    ListRemoveAt {
        list: Box<TypedExpr>,
        index: Box<TypedExpr>,
    },
    /// `list.set_at(index, item)`.
    ListSetAt {
        list: Box<TypedExpr>,
        index: Box<TypedExpr>,
        item: Box<TypedExpr>,
    },
    /// `none`.
    None,
    /// `some(value)`.
    Some(Box<TypedExpr>),
    /// `option.is_some()`.
    OptionIsSome(Box<TypedExpr>),
    /// `option.is_none()`.
    OptionIsNone(Box<TypedExpr>),
    /// `option.unwrap_or(default)`.
    OptionUnwrapOr {
        option: Box<TypedExpr>,
        default: Box<TypedExpr>,
    },
    /// `if cond { value } { else if cond { value } } else { value }`.
    /// Every value already has the conditional's result type; `int` values in a `float`
    /// conditional are wrapped in [`TypedExprKind::IntToFloat`].
    If(Box<TypedIfExpr>),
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

/// One callback-prop invocation inside an [`Action`].
#[derive(Debug, Clone, PartialEq)]
pub struct Invocation {
    callee: FieldId,
    callee_span: Span,
    args: Vec<TypedExpr>,
    span: Span,
}

impl Invocation {
    pub(crate) const fn new(
        callee: FieldId,
        callee_span: Span,
        args: Vec<TypedExpr>,
        span: Span,
    ) -> Self {
        Self {
            callee,
            callee_span,
            args,
            span,
        }
    }

    /// Callback `prop` field invoked by this statement.
    pub const fn callee(&self) -> FieldId {
        self.callee
    }

    /// Byte span of the callee identifier.
    pub const fn callee_span(&self) -> Span {
        self.callee_span
    }

    /// Lowered positional argument expressions in source order (wrapped in
    /// [`TypedExprKind::IntToFloat`] when coercing).
    pub fn args(&self) -> &[TypedExpr] {
        &self.args
    }

    /// Byte span of the full invocation statement (or forwarded callback name).
    pub const fn span(&self) -> Span {
        self.span
    }
}

/// One lowered statement inside an [`Action`].
#[derive(Debug, Clone, PartialEq)]
pub enum ActionStmt {
    Assign(Assignment),
    Invoke(Invocation),
}

/// One lowered parameter declared on an [`Action`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionParam {
    id: ParamId,
    name: String,
    ty: ValueType,
    span: Span,
}

impl ActionParam {
    pub(crate) fn new(id: ParamId, name: String, ty: ValueType, span: Span) -> Self {
        Self { id, name, ty, span }
    }

    pub const fn id(&self) -> ParamId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub const fn ty(&self) -> ValueType {
        self.ty
    }

    pub const fn span(&self) -> Span {
        self.span
    }
}

/// Lowered action containing optional parameters and statements (assignments and callback
/// invocations) in source order.
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    id: ActionId,
    params: Vec<ActionParam>,
    statements: Vec<ActionStmt>,
    span: Span,
}

impl Action {
    pub(crate) fn new(
        id: ActionId,
        params: Vec<ActionParam>,
        statements: Vec<ActionStmt>,
        span: Span,
    ) -> Self {
        Self {
            id,
            params,
            statements,
            span,
        }
    }

    pub const fn id(&self) -> ActionId {
        self.id
    }

    /// Declared action parameters with their resolved types (empty for `on_click` actions).
    pub fn params(&self) -> &[ActionParam] {
        &self.params
    }

    pub fn statements(&self) -> &[ActionStmt] {
        &self.statements
    }

    pub const fn span(&self) -> Span {
        self.span
    }
}

/// One `if` or `else if` branch of a conditional [`StyleLayer`].
#[derive(Debug, Clone, PartialEq)]
pub struct StyleBranch {
    condition: TypedExpr,
    style: NodeStyle,
}

impl StyleBranch {
    pub(crate) const fn new(condition: TypedExpr, style: NodeStyle) -> Self {
        Self { condition, style }
    }

    pub const fn condition(&self) -> &TypedExpr {
        &self.condition
    }

    pub const fn style(&self) -> &NodeStyle {
        &self.style
    }
}

/// One conditional `.use(if ...)` modifier on an [`ElementViewNode`], paired with the flattened
/// slots of the unconditional modifiers that follow it up to the next conditional modifier.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleLayer {
    branches: Vec<StyleBranch>,
    else_style: Option<NodeStyle>,
    after: NodeStyle,
}

impl StyleLayer {
    pub(crate) const fn new(
        branches: Vec<StyleBranch>,
        else_style: Option<NodeStyle>,
        after: NodeStyle,
    ) -> Self {
        Self {
            branches,
            else_style,
            after,
        }
    }

    pub fn branches(&self) -> &[StyleBranch] {
        &self.branches
    }

    pub const fn else_style(&self) -> Option<&NodeStyle> {
        self.else_style.as_ref()
    }

    /// Flattened slots of unconditional modifiers between this conditional modifier and the next
    /// (or the end of the element's modifier list).
    pub const fn after(&self) -> &NodeStyle {
        &self.after
    }
}

/// Lowered built-in UI element node (`Column`, `Row`, `Text`, `Button`, `TextInput`, or `ScrollView`).
#[derive(Debug, Clone, PartialEq)]
pub struct ElementViewNode {
    element: BuiltinElement,
    selector: String,
    style: NodeStyle,
    style_layers: Vec<StyleLayer>,
    align: Option<Align>,
    gap: Option<TypedExpr>,
    label: Option<TypedExpr>,
    value: Option<TypedExpr>,
    placeholder: Option<TypedExpr>,
    on_click: Option<ActionId>,
    on_change: Option<ActionId>,
    on_submit: Option<ActionId>,
    children: Vec<NodeId>,
    bindings: Vec<BindingId>,
}

impl ElementViewNode {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        element: BuiltinElement,
        selector: String,
        style: NodeStyle,
        style_layers: Vec<StyleLayer>,
        align: Option<Align>,
        gap: Option<TypedExpr>,
        label: Option<TypedExpr>,
        value: Option<TypedExpr>,
        placeholder: Option<TypedExpr>,
        on_click: Option<ActionId>,
        on_change: Option<ActionId>,
        on_submit: Option<ActionId>,
        children: Vec<NodeId>,
        bindings: Vec<BindingId>,
    ) -> Self {
        Self {
            element,
            selector,
            style,
            style_layers,
            align,
            gap,
            label,
            value,
            placeholder,
            on_click,
            on_change,
            on_submit,
            children,
            bindings,
        }
    }

    pub const fn element(&self) -> BuiltinElement {
        self.element
    }

    /// Static view selector matching `weft snapshot` for single-component views (for example `"view[0].3.2"`).
    pub fn selector(&self) -> &str {
        &self.selector
    }

    pub const fn style(&self) -> &NodeStyle {
        &self.style
    }

    /// Ordered conditional `.use(...)` layers applied on top of [`Self::style`].
    pub fn style_layers(&self) -> &[StyleLayer] {
        &self.style_layers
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

    pub const fn value(&self) -> Option<&TypedExpr> {
        self.value.as_ref()
    }

    pub const fn placeholder(&self) -> Option<&TypedExpr> {
        self.placeholder.as_ref()
    }

    pub const fn on_click(&self) -> Option<ActionId> {
        self.on_click
    }

    pub const fn on_change(&self) -> Option<ActionId> {
        self.on_change
    }

    pub const fn on_submit(&self) -> Option<ActionId> {
        self.on_submit
    }

    pub fn children(&self) -> &[NodeId] {
        &self.children
    }

    /// Surviving style-argument bindings referenced by this node's [`NodeStyle`].
    pub fn bindings(&self) -> &[BindingId] {
        &self.bindings
    }
}

/// Lowered value of one `prop` argument on a [`CallViewNode`], in the calling component's context.
#[derive(Debug, Clone, PartialEq)]
pub enum PropArgValue {
    /// Reactive expression evaluated in the caller's context.
    Expr(TypedExpr),
    /// Action block lowered into the calling component's action table.
    Action(ActionId),
    /// Caller's own callback `prop` field forwarded unchanged.
    ForwardCallback(FieldId),
}

/// One named `prop` argument passed on a [`CallViewNode`].
#[derive(Debug, Clone, PartialEq)]
pub struct PropArg {
    prop: FieldId,
    value: PropArgValue,
    span: Span,
}

impl PropArg {
    pub(crate) const fn new(prop: FieldId, value: PropArgValue, span: Span) -> Self {
        Self { prop, value, span }
    }

    /// Target `prop` field id on the callee component.
    pub const fn prop(&self) -> FieldId {
        self.prop
    }

    pub const fn value(&self) -> &PropArgValue {
        &self.value
    }

    pub const fn span(&self) -> Span {
        self.span
    }
}

/// Caller-supplied content for one named slot on a [`CallViewNode`].
#[derive(Debug, Clone, PartialEq)]
pub struct SlotContent {
    name: String,
    span: Span,
    nodes: Vec<NodeId>,
}

impl SlotContent {
    pub(crate) fn new(name: String, span: Span, nodes: Vec<NodeId>) -> Self {
        Self { name, span, nodes }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub const fn span(&self) -> Span {
        self.span
    }

    /// Content nodes in source order, indexed into the calling component's node arena.
    pub fn nodes(&self) -> &[NodeId] {
        &self.nodes
    }
}

/// Component invocation node in a component's view.
#[derive(Debug, Clone, PartialEq)]
pub struct CallViewNode {
    callee: ComponentId,
    site_ordinal: usize,
    args: Vec<PropArg>,
    default_content: Vec<NodeId>,
    named_slots: Vec<SlotContent>,
}

impl CallViewNode {
    pub(crate) fn new(
        callee: ComponentId,
        site_ordinal: usize,
        args: Vec<PropArg>,
        default_content: Vec<NodeId>,
        named_slots: Vec<SlotContent>,
    ) -> Self {
        Self {
            callee,
            site_ordinal,
            args,
            default_content,
            named_slots,
        }
    }

    /// Program-wide [`ComponentId`] of the invoked component.
    pub const fn callee(&self) -> ComponentId {
        self.callee
    }

    /// Zero-based position of this call among its lexical owner's calls to the same callee,
    /// in source order (slot content included).
    pub const fn site_ordinal(&self) -> usize {
        self.site_ordinal
    }

    /// Supplied `prop` arguments in source order.
    pub fn args(&self) -> &[PropArg] {
        &self.args
    }

    /// Default slot content nodes in source order, living in the calling component's node arena.
    pub fn default_content(&self) -> &[NodeId] {
        &self.default_content
    }

    /// Named slot providers in source order, whose nodes live in the calling component's node arena.
    pub fn named_slots(&self) -> &[SlotContent] {
        &self.named_slots
    }

    /// Content nodes for the default slot (`None`) or a named slot (`Some(name)`).
    pub fn slot_content(&self, name: Option<&str>) -> &[NodeId] {
        match name {
            None => &self.default_content,
            Some(name) => self
                .named_slots
                .iter()
                .find(|slot| slot.name == name)
                .map_or(&[], |slot| slot.nodes.as_slice()),
        }
    }
}

/// Slot outlet node (`slot` or `slot(name)`) in a component's view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutletViewNode {
    name: Option<String>,
}

impl OutletViewNode {
    pub(crate) const fn new(name: Option<String>) -> Self {
        Self { name }
    }

    /// `None` for the default outlet (`slot`), or `Some(name)` for a named outlet (`slot(name)`).
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }
}

/// One conditional branch (`if` or `else if`) of an [`IfViewNode`].
#[derive(Debug, Clone, PartialEq)]
pub struct IfBranch {
    binding: Option<LoopVarId>,
    condition: TypedExpr,
    nodes: Vec<NodeId>,
    span: Span,
}

impl IfBranch {
    pub(crate) fn new(
        binding: Option<LoopVarId>,
        condition: TypedExpr,
        nodes: Vec<NodeId>,
        span: Span,
    ) -> Self {
        Self {
            binding,
            condition,
            nodes,
            span,
        }
    }

    /// Pattern variable bound by `if some(name) = expr`, or `None` for a boolean `if` branch.
    pub const fn binding(&self) -> Option<LoopVarId> {
        self.binding
    }

    pub const fn condition(&self) -> &TypedExpr {
        &self.condition
    }

    /// Body nodes in source order, indexed into the owning component's node arena.
    pub fn nodes(&self) -> &[NodeId] {
        &self.nodes
    }

    pub const fn span(&self) -> Span {
        self.span
    }
}

/// Conditional view node (`if`/`else if`/`else`) in a component's view.
#[derive(Debug, Clone, PartialEq)]
pub struct IfViewNode {
    branches: Vec<IfBranch>,
    else_nodes: Vec<NodeId>,
}

impl IfViewNode {
    pub(crate) fn new(branches: Vec<IfBranch>, else_nodes: Vec<NodeId>) -> Self {
        Self {
            branches,
            else_nodes,
        }
    }

    /// Ordered `if` and `else if` branches.
    pub fn branches(&self) -> &[IfBranch] {
        &self.branches
    }

    /// Nodes of the final `else` block in source order, or empty when no `else` block is present.
    pub fn else_nodes(&self) -> &[NodeId] {
        &self.else_nodes
    }
}

/// Repeated view node (`for item [, index] in list [key expr] { ... }`) in a component's view.
#[derive(Debug, Clone, PartialEq)]
pub struct ForViewNode {
    item: LoopVarId,
    index: Option<LoopVarId>,
    list: TypedExpr,
    key: Option<TypedExpr>,
    body: Vec<NodeId>,
}

impl ForViewNode {
    pub(crate) fn new(
        item: LoopVarId,
        index: Option<LoopVarId>,
        list: TypedExpr,
        key: Option<TypedExpr>,
        body: Vec<NodeId>,
    ) -> Self {
        Self {
            item,
            index,
            list,
            key,
            body,
        }
    }

    /// Loop variable bound to each list element.
    pub const fn item(&self) -> LoopVarId {
        self.item
    }

    /// Optional loop variable bound to each element's zero-based `int` index.
    pub const fn index(&self) -> Option<LoopVarId> {
        self.index
    }

    /// Expression producing the `list<T>` to iterate.
    pub const fn list(&self) -> &TypedExpr {
        &self.list
    }

    /// Optional key expression of type `int` or `string`; `None` means index-keyed.
    pub const fn key(&self) -> Option<&TypedExpr> {
        self.key.as_ref()
    }

    /// Body nodes in source order, indexed into the owning component's node arena.
    pub fn body(&self) -> &[NodeId] {
        &self.body
    }
}

/// Kind of a lowered [`ViewNode`].
#[derive(Debug, Clone, PartialEq)]
pub enum ViewNodeKind {
    Element(Box<ElementViewNode>),
    Call(CallViewNode),
    Outlet(OutletViewNode),
    If(IfViewNode),
    For(Box<ForViewNode>),
}

/// Lowered view tree node with preorder [`NodeId`], source [`Span`], and [`ViewNodeKind`].
#[derive(Debug, Clone, PartialEq)]
pub struct ViewNode {
    id: NodeId,
    span: Span,
    kind: ViewNodeKind,
}

impl ViewNode {
    pub(crate) const fn new(id: NodeId, span: Span, kind: ViewNodeKind) -> Self {
        Self { id, span, kind }
    }

    pub(crate) fn set_element_children(&mut self, children: Vec<NodeId>) {
        if let ViewNodeKind::Element(el) = &mut self.kind {
            el.children = children;
        }
    }

    pub(crate) fn set_call_content(
        &mut self,
        default_content: Vec<NodeId>,
        named_slots: Vec<SlotContent>,
    ) {
        if let ViewNodeKind::Call(call) = &mut self.kind {
            call.default_content = default_content;
            call.named_slots = named_slots;
        }
    }

    pub(crate) fn set_if_contents(&mut self, branches: Vec<IfBranch>, else_nodes: Vec<NodeId>) {
        if let ViewNodeKind::If(if_node) = &mut self.kind {
            if_node.branches = branches;
            if_node.else_nodes = else_nodes;
        }
    }

    pub(crate) fn set_for_body(&mut self, body: Vec<NodeId>) {
        if let ViewNodeKind::For(for_node) = &mut self.kind {
            for_node.body = body;
        }
    }

    pub const fn id(&self) -> NodeId {
        self.id
    }

    pub const fn span(&self) -> Span {
        self.span
    }

    pub const fn kind(&self) -> &ViewNodeKind {
        &self.kind
    }

    pub fn as_element(&self) -> Option<&ElementViewNode> {
        match &self.kind {
            ViewNodeKind::Element(el) => Some(el),
            _ => None,
        }
    }

    pub fn as_call(&self) -> Option<&CallViewNode> {
        match &self.kind {
            ViewNodeKind::Call(call) => Some(call),
            _ => None,
        }
    }

    pub fn as_outlet(&self) -> Option<&OutletViewNode> {
        match &self.kind {
            ViewNodeKind::Outlet(outlet) => Some(outlet),
            _ => None,
        }
    }

    pub fn as_if(&self) -> Option<&IfViewNode> {
        match &self.kind {
            ViewNodeKind::If(if_node) => Some(if_node),
            _ => None,
        }
    }

    pub fn as_for(&self) -> Option<&ForViewNode> {
        match &self.kind {
            ViewNodeKind::For(for_node) => Some(for_node),
            _ => None,
        }
    }
}

/// Lowered reactive field (`prop`, `state`, `derived`, or `inject`) with its resolved type.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    id: FieldId,
    name: String,
    kind: FieldKind,
    ty: ValueType,
    init: Option<TypedExpr>,
    derived_deps: Vec<FieldId>,
    context: Option<ContextId>,
    span: Span,
}

impl Field {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        id: FieldId,
        name: String,
        kind: FieldKind,
        ty: ValueType,
        init: Option<TypedExpr>,
        derived_deps: Vec<FieldId>,
        context: Option<ContextId>,
        span: Span,
    ) -> Self {
        Self {
            id,
            name,
            kind,
            ty,
            init,
            derived_deps,
            context,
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

    /// Optional typed initializer; `None` means the typed default value for [`Field::ty`]
    /// (or no initializer for an injected field).
    pub const fn init(&self) -> Option<&TypedExpr> {
        self.init.as_ref()
    }

    /// Direct reactive dependencies for a `derived` field (empty for `prop`, `state`, and `inject`).
    pub fn derived_deps(&self) -> &[FieldId] {
        &self.derived_deps
    }

    /// Context resolved by an `inject` field, or `None` for every other field.
    pub const fn context(&self) -> Option<ContextId> {
        self.context
    }

    pub const fn span(&self) -> Span {
        self.span
    }
}

/// Lowered component, owning all fields, provides, actions, hooks, bindings, loop variables, and view nodes.
#[derive(Debug, Clone, PartialEq)]
pub struct Component {
    id: ComponentId,
    name: String,
    public: bool,
    file: Option<Arc<Path>>,
    span: Span,
    fields: Vec<Field>,
    provides: Vec<Provide>,
    theme: Option<ThemeMember>,
    init_order: Vec<FieldId>,
    derived_order: Vec<FieldId>,
    actions: Vec<Action>,
    on_mount: Option<(ActionId, Span)>,
    on_unmount: Option<(ActionId, Span)>,
    bindings: Vec<StyleBinding>,
    loop_vars: Vec<LoopVar>,
    nodes: Vec<ViewNode>,
    view_roots: Vec<NodeId>,
}

impl Component {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        id: ComponentId,
        name: String,
        public: bool,
        file: Option<Arc<Path>>,
        span: Span,
        fields: Vec<Field>,
        provides: Vec<Provide>,
        theme: Option<ThemeMember>,
        init_order: Vec<FieldId>,
        derived_order: Vec<FieldId>,
        actions: Vec<Action>,
        on_mount: Option<(ActionId, Span)>,
        on_unmount: Option<(ActionId, Span)>,
        bindings: Vec<StyleBinding>,
        loop_vars: Vec<LoopVar>,
        nodes: Vec<ViewNode>,
        view_roots: Vec<NodeId>,
    ) -> Self {
        Self {
            id,
            name,
            public,
            file,
            span,
            fields,
            provides,
            theme,
            init_order,
            derived_order,
            actions,
            on_mount,
            on_unmount,
            bindings,
            loop_vars,
            nodes,
            view_roots,
        }
    }

    pub(crate) fn remap_component_ids(&mut self, remap: &[Option<ComponentId>]) {
        self.id = remap[self.id.index()].expect("component id in remap table");
        for node in &mut self.nodes {
            if let ViewNodeKind::Call(call) = &mut node.kind {
                call.callee = remap[call.callee.index()].expect("callee component id in remap");
            }
        }
    }

    pub const fn id(&self) -> ComponentId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub const fn is_public(&self) -> bool {
        self.public
    }

    /// Owning module path when analyzed through a module resolver, or `None` for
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

    /// Context `provide` members declared by this component, in source order.
    pub fn provides(&self) -> &[Provide] {
        &self.provides
    }

    /// Reactive `theme = expr` member declared by this component, if any.
    pub const fn theme(&self) -> Option<&ThemeMember> {
        self.theme.as_ref()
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

    /// All lowered actions (view actions followed by lifecycle hooks), indexed by [`ActionId`].
    pub fn actions(&self) -> &[Action] {
        &self.actions
    }

    /// Look up an action by an id issued by this component.
    pub fn action(&self, id: ActionId) -> &Action {
        &self.actions[id.index()]
    }

    /// Lowered `on_mount` lifecycle hook action, if declared on this component.
    pub const fn on_mount(&self) -> Option<ActionId> {
        match self.on_mount {
            Some((id, _)) => Some(id),
            None => None,
        }
    }

    /// Lowered `on_unmount` lifecycle hook action, if declared on this component.
    pub const fn on_unmount(&self) -> Option<ActionId> {
        match self.on_unmount {
            Some((id, _)) => Some(id),
            None => None,
        }
    }

    /// All surviving style-argument bindings, indexed by [`BindingId`].
    pub fn bindings(&self) -> &[StyleBinding] {
        &self.bindings
    }

    /// Look up a surviving style binding by an id issued by this component.
    pub fn binding(&self, id: BindingId) -> &StyleBinding {
        &self.bindings[id.index()]
    }

    /// All lowered `for` loop variables declared in this component's view, indexed by [`LoopVarId`].
    pub fn loop_vars(&self) -> &[LoopVar] {
        &self.loop_vars
    }

    /// Look up a loop variable by an id issued by this component.
    pub fn loop_var(&self, id: LoopVarId) -> &LoopVar {
        &self.loop_vars[id.index()]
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
    contexts: Vec<Context>,
    themes: Vec<Theme>,
    types: TypeTable,
    source_visible_themes: BTreeMap<Arc<str>, ThemeId>,
    file_visible_themes: BTreeMap<Arc<Path>, BTreeMap<Arc<str>, ThemeId>>,
}

impl ExecutableProgram {
    pub(crate) fn new(entry_file: Option<Arc<Path>>, components: Vec<Component>) -> Self {
        Self {
            entry_file,
            components,
            contexts: Vec::new(),
            themes: Vec::new(),
            types: TypeTable::default(),
            source_visible_themes: BTreeMap::new(),
            file_visible_themes: BTreeMap::new(),
        }
    }

    pub(crate) fn with_types(mut self, types: TypeTable) -> Self {
        self.types = types;
        self
    }

    pub(crate) fn with_contexts(mut self, contexts: Vec<Context>) -> Self {
        self.contexts = contexts;
        self
    }

    pub(crate) fn with_themes(mut self, themes: Vec<Theme>) -> Self {
        self.themes = themes;
        self
    }

    pub(crate) fn with_source_visible_themes(
        mut self,
        themes: BTreeMap<Arc<str>, ThemeId>,
    ) -> Self {
        self.source_visible_themes = themes;
        self
    }

    pub(crate) fn with_file_visible_themes(
        mut self,
        themes: BTreeMap<Arc<Path>, BTreeMap<Arc<str>, ThemeId>>,
    ) -> Self {
        self.file_visible_themes = themes;
        self
    }

    /// All contexts of every reachable module, ordered by module compilation order and
    /// declaration order within each module, indexed by [`ContextId`].
    pub fn contexts(&self) -> &[Context] {
        &self.contexts
    }

    /// Look up a context by an id issued by this program.
    pub fn context(&self, id: ContextId) -> &Context {
        &self.contexts[id.index()]
    }

    /// All themes of every reachable module, ordered by module compilation order and
    /// declaration order within each module, indexed by [`ThemeId`].
    pub fn themes(&self) -> &[Theme] {
        &self.themes
    }

    /// Look up a theme by an id issued by this program.
    pub fn theme(&self, id: ThemeId) -> &Theme {
        &self.themes[id.index()]
    }

    /// Look up a theme visible in `component`'s defining file (declared there or imported into
    /// it) by the bare name it has in that file.
    pub fn visible_theme(&self, component: ComponentId, name: &str) -> Option<ThemeId> {
        let comp = self.components.get(component.index())?;
        match comp.file() {
            Some(file) => self.file_visible_themes.get(file)?.get(name).copied(),
            None => self.source_visible_themes.get(name).copied(),
        }
    }

    /// Compound type table and record declarations of every module of the analyzed graph.
    pub fn types(&self) -> &TypeTable {
        &self.types
    }

    /// Program-independent canonical description of `ty`, equal across two programs exactly
    /// when the types are identical: scalars and callbacks by shape, lists by element, and
    /// records by defining file, name, field names in order and field types.
    pub fn type_descriptor(&self, ty: ValueType) -> String {
        self.types.descriptor(ty)
    }

    /// Root-relative entry path when analyzed through a module resolver, or `None` for
    /// single-buffer source analysis.
    pub fn entry_file(&self) -> Option<&Path> {
        self.entry_file.as_deref()
    }

    /// Entry-module components in source order, followed by transitively reached components of
    /// other files ordered by root-relative path (with `/`) and source order, indexed by
    /// [`ComponentId`].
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

pub(crate) fn format_path(path: &Path) -> Cow<'_, str> {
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
        FieldKind::Inject => "inject",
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

pub(crate) fn compare_op_symbol(op: CompareOp) -> &'static str {
    match op {
        CompareOp::Eq => "==",
        CompareOp::Ne => "!=",
        CompareOp::Lt => "<",
        CompareOp::Le => "<=",
        CompareOp::Gt => ">",
        CompareOp::Ge => ">=",
    }
}

pub(crate) fn logic_op_symbol(op: LogicOp) -> &'static str {
    match op {
        LogicOp::And => "&&",
        LogicOp::Or => "||",
    }
}

fn unary_op_symbol(op: UnaryOp) -> &'static str {
    match op {
        UnaryOp::Neg => "-",
        UnaryOp::Not => "!",
    }
}

fn write_typed_expr(
    f: &mut fmt::Formatter<'_>,
    types: &TypeTable,
    expr: &TypedExpr,
) -> fmt::Result {
    match expr.kind() {
        TypedExprKind::Int(v) => write!(f, "{v}")?,
        TypedExprKind::Float(v) => write_f64_literal(f, *v)?,
        TypedExprKind::Bool(v) => write!(f, "{v}")?,
        TypedExprKind::String(s) => write_quoted(f, s)?,
        TypedExprKind::FieldRead(id) => write!(f, "{id}")?,
        TypedExprKind::ParamRead(id) => write!(f, "{id}")?,
        TypedExprKind::LoopRead(id) => write!(f, "{id}")?,
        TypedExprKind::Theme(id) => write!(f, "{id}")?,
        TypedExprKind::Binary { op, lhs, rhs } => {
            f.write_str("(")?;
            write_typed_expr(f, types, lhs)?;
            write!(f, " {} ", bin_op_symbol(*op))?;
            write_typed_expr(f, types, rhs)?;
            f.write_str(")")?;
        }
        TypedExprKind::Unary { op, operand } => {
            write!(f, "({}", unary_op_symbol(*op))?;
            write_typed_expr(f, types, operand)?;
            f.write_str(")")?;
        }
        TypedExprKind::Compare { op, lhs, rhs } => {
            f.write_str("(")?;
            write_typed_expr(f, types, lhs)?;
            write!(f, " {} ", compare_op_symbol(*op))?;
            write_typed_expr(f, types, rhs)?;
            f.write_str(")")?;
        }
        TypedExprKind::Logical { op, lhs, rhs } => {
            f.write_str("(")?;
            write_typed_expr(f, types, lhs)?;
            write!(f, " {} ", logic_op_symbol(*op))?;
            write_typed_expr(f, types, rhs)?;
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
                    TemplatePart::Param { param, span } => {
                        write!(f, "{param}")?;
                        write_span(f, *span)?;
                    }
                    TemplatePart::Loop { var, span } => {
                        write!(f, "{var}")?;
                        write_span(f, *span)?;
                    }
                }
            }
            f.write_str("])")?;
        }
        TypedExprKind::IntToFloat(inner) => {
            f.write_str("int_to_float(")?;
            write_typed_expr(f, types, inner)?;
            f.write_str(")")?;
        }
        TypedExprKind::List(items) => {
            f.write_str("list([")?;
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    f.write_str(", ")?;
                }
                write_typed_expr(f, types, item)?;
            }
            f.write_str("])")?;
        }
        TypedExprKind::Record { record, fields } => {
            write!(f, "record({} {{", types.record(*record).name())?;
            write_field_writes(f, types, *record, fields)?;
            f.write_str("}")?;
            f.write_str(")")?;
        }
        TypedExprKind::FieldGet { target, index } => {
            f.write_str("field_get(")?;
            write_typed_expr(f, types, target)?;
            let ValueType::Record(record) = target.ty() else {
                return Err(fmt::Error);
            };
            write!(f, ", {})", types.record(record).fields()[*index].name())?;
        }
        TypedExprKind::RecordWith { base, fields } => {
            f.write_str("record_with(")?;
            write_typed_expr(f, types, base)?;
            f.write_str(", {")?;
            let ValueType::Record(record) = base.ty() else {
                return Err(fmt::Error);
            };
            write_field_writes(f, types, record, fields)?;
            f.write_str("})")?;
        }
        TypedExprKind::ListLen(list) => {
            f.write_str("list_len(")?;
            write_typed_expr(f, types, list)?;
            f.write_str(")")?;
        }
        TypedExprKind::ListAppend { list, item } => {
            f.write_str("list_append(")?;
            write_typed_expr(f, types, list)?;
            f.write_str(", ")?;
            write_typed_expr(f, types, item)?;
            f.write_str(")")?;
        }
        TypedExprKind::ListRemoveAt { list, index } => {
            f.write_str("list_remove_at(")?;
            write_typed_expr(f, types, list)?;
            f.write_str(", ")?;
            write_typed_expr(f, types, index)?;
            f.write_str(")")?;
        }
        TypedExprKind::ListSetAt { list, index, item } => {
            f.write_str("list_set_at(")?;
            write_typed_expr(f, types, list)?;
            f.write_str(", ")?;
            write_typed_expr(f, types, index)?;
            f.write_str(", ")?;
            write_typed_expr(f, types, item)?;
            f.write_str(")")?;
        }
        TypedExprKind::None => f.write_str("none")?,
        TypedExprKind::Some(inner) => {
            f.write_str("some(")?;
            write_typed_expr(f, types, inner)?;
            f.write_str(")")?;
        }
        TypedExprKind::OptionIsSome(option) => {
            f.write_str("option_is_some(")?;
            write_typed_expr(f, types, option)?;
            f.write_str(")")?;
        }
        TypedExprKind::OptionIsNone(option) => {
            f.write_str("option_is_none(")?;
            write_typed_expr(f, types, option)?;
            f.write_str(")")?;
        }
        TypedExprKind::OptionUnwrapOr { option, default } => {
            f.write_str("option_unwrap_or(")?;
            write_typed_expr(f, types, option)?;
            f.write_str(", ")?;
            write_typed_expr(f, types, default)?;
            f.write_str(")")?;
        }
        TypedExprKind::If(if_expr) => {
            f.write_str("(if ")?;
            for (idx, branch) in if_expr.branches().iter().enumerate() {
                if idx > 0 {
                    f.write_str(" else if ")?;
                }
                write_typed_expr(f, types, branch.condition())?;
                f.write_str(" { ")?;
                write_typed_expr(f, types, branch.value())?;
                f.write_str(" }")?;
            }
            f.write_str(" else { ")?;
            write_typed_expr(f, types, if_expr.else_value())?;
            f.write_str(" })")?;
        }
    }
    write!(f, ":{}", types.label(expr.ty()))?;
    write_span(f, expr.span())
}

/// `name=value, ...` for the supplied arguments of a record construction or `with`.
fn write_field_writes(
    f: &mut fmt::Formatter<'_>,
    types: &TypeTable,
    record: RecordId,
    fields: &[(usize, TypedExpr)],
) -> fmt::Result {
    for (idx, (index, value)) in fields.iter().enumerate() {
        if idx > 0 {
            f.write_str(", ")?;
        }
        write!(f, "{}=", types.record(record).fields()[*index].name())?;
        write_typed_expr(f, types, value)?;
    }
    Ok(())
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
        NodeLength::Token(token) => write!(f, "theme.{token}"),
        NodeLength::Binding(id) => write!(f, "{id}"),
    }
}

fn write_color_value(f: &mut fmt::Formatter<'_>, value: StyleColor) -> fmt::Result {
    match value {
        StyleColor::Literal(color) => write_color(f, color),
        StyleColor::Token(token) => write!(f, "theme.{token}"),
    }
}

fn write_number_value(f: &mut fmt::Formatter<'_>, value: StyleNumber) -> fmt::Result {
    match value {
        StyleNumber::Literal(value) => write_f32(f, value),
        StyleNumber::Token(token) => write!(f, "theme.{token}"),
    }
}

fn write_fill_value(f: &mut fmt::Formatter<'_>, value: StyleFill) -> fmt::Result {
    let gradient = match value {
        StyleFill::Color(color) => return write_color_value(f, color),
        StyleFill::Gradient(gradient) => gradient,
    };
    match gradient.kind() {
        StyleGradientKind::Linear { angle } => {
            f.write_str("linear(")?;
            write_number_value(f, angle)?;
            f.write_str(", ")?;
        }
        StyleGradientKind::Radial => f.write_str("radial(")?,
    }
    for (idx, &color) in gradient.colors().iter().enumerate() {
        if idx > 0 {
            f.write_str(", ")?;
        }
        write_color_value(f, color)?;
    }
    f.write_str(")")
}

fn write_number_slot(
    f: &mut fmt::Formatter<'_>,
    name: &str,
    value: Option<StyleNumber>,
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
    write_number_value(f, value)
}

fn write_node_style_slots(f: &mut fmt::Formatter<'_>, style: &NodeStyle) -> fmt::Result {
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
        write_fill_value(f, bg)?;
    }
    if let Some(hover_bg) = style.hover_bg() {
        if !first {
            f.write_str(", ")?;
        }
        first = false;
        f.write_str("hover_bg=")?;
        write_fill_value(f, hover_bg)?;
    }
    write_number_slot(f, "radius", style.radius(), &mut first)?;
    if let Some(border) = style.border() {
        if !first {
            f.write_str(", ")?;
        }
        first = false;
        f.write_str("border=(")?;
        write_number_value(f, border.width)?;
        f.write_str(", ")?;
        write_color_value(f, border.color)?;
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
        first = false;
        f.write_str("color=")?;
        write_color_value(f, color)?;
    }
    write_number_slot(f, "grow", style.grow(), &mut first)?;
    write_number_slot(f, "shrink", style.shrink(), &mut first)?;
    write_number_slot(f, "min_width", style.min_width(), &mut first)?;
    write_number_slot(f, "max_width", style.max_width(), &mut first)?;
    write_number_slot(f, "min_height", style.min_height(), &mut first)?;
    write_number_slot(f, "max_height", style.max_height(), &mut first)?;
    write_number_slot(f, "opacity", style.opacity(), &mut first)?;
    if let Some(clip) = style.clip() {
        if !first {
            f.write_str(", ")?;
        }
        first = false;
        write!(f, "clip={clip}")?;
    }
    if let Some(shadow) = style.shadow() {
        if !first {
            f.write_str(", ")?;
        }
        f.write_str("shadow=(")?;
        for number in [shadow.x, shadow.y, shadow.blur] {
            write_number_value(f, number)?;
            f.write_str(", ")?;
        }
        write_color_value(f, shadow.color)?;
        f.write_str(")")?;
    }
    Ok(())
}

fn write_node_style(f: &mut fmt::Formatter<'_>, style: &NodeStyle) -> fmt::Result {
    f.write_str("style={")?;
    write_node_style_slots(f, style)?;
    f.write_str("}")
}

fn write_style_layer(
    f: &mut fmt::Formatter<'_>,
    types: &TypeTable,
    layer: &StyleLayer,
) -> fmt::Result {
    f.write_str(" use=(if ")?;
    for (idx, branch) in layer.branches().iter().enumerate() {
        if idx > 0 {
            f.write_str(" else if ")?;
        }
        write_typed_expr(f, types, branch.condition())?;
        f.write_str(" {")?;
        write_node_style_slots(f, branch.style())?;
        f.write_str("}")?;
    }
    if let Some(else_style) = layer.else_style() {
        f.write_str(" else {")?;
        write_node_style_slots(f, else_style)?;
        f.write_str("}")?;
    }
    f.write_str(")")?;
    if !layer.after().is_empty() {
        f.write_str(" ")?;
        write_node_style(f, layer.after())?;
    }
    Ok(())
}

fn write_indent(f: &mut fmt::Formatter<'_>, depth: usize) -> fmt::Result {
    for _ in 0..depth {
        f.write_str("  ")?;
    }
    Ok(())
}

fn write_node_tree(
    f: &mut fmt::Formatter<'_>,
    program: &ExecutableProgram,
    comp: &Component,
    node_id: NodeId,
    depth: usize,
) -> fmt::Result {
    let types = program.types();
    let node = comp.node(node_id);
    f.write_str("\n")?;
    write_indent(f, depth)?;
    match node.kind() {
        ViewNodeKind::Element(el) => {
            write!(
                f,
                "node {} {} {} ",
                node.id(),
                el.selector(),
                el.element().name()
            )?;
            write_span(f, node.span())?;
            if let Some(label) = el.label() {
                f.write_str(" label=")?;
                write_typed_expr(f, types, label)?;
            }
            if let Some(value) = el.value() {
                f.write_str(" value=")?;
                write_typed_expr(f, types, value)?;
            }
            if let Some(placeholder) = el.placeholder() {
                f.write_str(" placeholder=")?;
                write_typed_expr(f, types, placeholder)?;
            }
            if let Some(align) = el.align() {
                write!(f, " align={align}")?;
            }
            if let Some(gap) = el.gap() {
                f.write_str(" gap=")?;
                write_typed_expr(f, types, gap)?;
            }
            if let Some(action_id) = el.on_click() {
                write!(f, " on_click={action_id}")?;
            }
            if let Some(action_id) = el.on_change() {
                write!(f, " on_change={action_id}")?;
            }
            if let Some(action_id) = el.on_submit() {
                write!(f, " on_submit={action_id}")?;
            }
            f.write_str(" ")?;
            write_node_style(f, el.style())?;
            for layer in el.style_layers() {
                write_style_layer(f, types, layer)?;
            }
            if !el.bindings().is_empty() {
                f.write_str(" bindings=[")?;
                for (idx, &binding_id) in el.bindings().iter().enumerate() {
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
                    write_typed_expr(f, types, binding.expr())?;
                    f.write_str(")")?;
                }
                f.write_str("]")?;
            }
            for &child_id in el.children() {
                write_node_tree(f, program, comp, child_id, depth + 1)?;
            }
        }
        ViewNodeKind::Call(call) => {
            let callee = program.component(call.callee());
            write!(
                f,
                "node {} call {} {} site={} ",
                node.id(),
                call.callee(),
                callee.name(),
                call.site_ordinal()
            )?;
            write_span(f, node.span())?;
            if !call.args().is_empty() {
                f.write_str(" args=[")?;
                for (idx, arg) in call.args().iter().enumerate() {
                    if idx > 0 {
                        f.write_str(", ")?;
                    }
                    let prop = callee.field(arg.prop());
                    write!(f, "{}({})=", arg.prop(), prop.name())?;
                    match arg.value() {
                        PropArgValue::Expr(expr) => write_typed_expr(f, types, expr)?,
                        PropArgValue::Action(action_id) => write!(f, "{action_id}")?,
                        PropArgValue::ForwardCallback(field_id) => {
                            write!(f, "forward({field_id})")?;
                        }
                    }
                    f.write_str(" ")?;
                    write_span(f, arg.span())?;
                }
                f.write_str("]")?;
            }
            if !call.default_content().is_empty() {
                f.write_str("\n")?;
                write_indent(f, depth + 1)?;
                f.write_str("slot default")?;
                for &child_id in call.default_content() {
                    write_node_tree(f, program, comp, child_id, depth + 2)?;
                }
            }
            for slot in call.named_slots() {
                f.write_str("\n")?;
                write_indent(f, depth + 1)?;
                write!(f, "slot {} ", slot.name())?;
                write_span(f, slot.span())?;
                for &child_id in slot.nodes() {
                    write_node_tree(f, program, comp, child_id, depth + 2)?;
                }
            }
        }
        ViewNodeKind::Outlet(outlet) => {
            write!(f, "node {} outlet", node.id())?;
            if let Some(name) = outlet.name() {
                write!(f, " {name}")?;
            }
            f.write_str(" ")?;
            write_span(f, node.span())?;
        }
        ViewNodeKind::If(if_node) => {
            write!(f, "node {} if ", node.id())?;
            write_span(f, node.span())?;
            for branch in if_node.branches() {
                f.write_str("\n")?;
                write_indent(f, depth + 1)?;
                if let Some(binding_id) = branch.binding() {
                    let binding = comp.loop_var(binding_id);
                    write!(
                        f,
                        "branch some({} {}: {} ",
                        binding.id(),
                        binding.name(),
                        types.label(binding.ty())
                    )?;
                    write_span(f, binding.span())?;
                    f.write_str(") = ")?;
                } else {
                    f.write_str("branch cond=")?;
                }
                write_typed_expr(f, types, branch.condition())?;
                f.write_str(" ")?;
                write_span(f, branch.span())?;
                for &child_id in branch.nodes() {
                    write_node_tree(f, program, comp, child_id, depth + 2)?;
                }
            }
            if !if_node.else_nodes().is_empty() {
                f.write_str("\n")?;
                write_indent(f, depth + 1)?;
                f.write_str("else")?;
                for &child_id in if_node.else_nodes() {
                    write_node_tree(f, program, comp, child_id, depth + 2)?;
                }
            }
        }
        ViewNodeKind::For(for_node) => {
            let item = comp.loop_var(for_node.item());
            write!(
                f,
                "node {} for {} {}: {} ",
                node.id(),
                item.id(),
                item.name(),
                types.label(item.ty())
            )?;
            write_span(f, item.span())?;
            if let Some(index_id) = for_node.index() {
                let index = comp.loop_var(index_id);
                write!(
                    f,
                    ", {} {}: {} ",
                    index.id(),
                    index.name(),
                    types.label(index.ty())
                )?;
                write_span(f, index.span())?;
            }
            f.write_str(" in ")?;
            write_typed_expr(f, types, for_node.list())?;
            if let Some(key) = for_node.key() {
                f.write_str(" key ")?;
                write_typed_expr(f, types, key)?;
            }
            f.write_str(" ")?;
            write_span(f, node.span())?;
            for &child_id in for_node.body() {
                write_node_tree(f, program, comp, child_id, depth + 1)?;
            }
        }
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
        let types = &self.types;
        for (index, record) in types.records().iter().enumerate() {
            write!(f, "\nrecord r{index} ")?;
            if record.is_public() {
                f.write_str("pub ")?;
            }
            f.write_str(record.name())?;
            if let Some(file) = record.file() {
                write!(f, " file={}", format_path(file))?;
            }
            f.write_str(" ")?;
            write_span(f, record.span())?;
            for (field_index, field) in record.fields().iter().enumerate() {
                write!(
                    f,
                    "\n  field #{field_index} {}: {} ",
                    field.name(),
                    types.label(field.ty())
                )?;
                write_span(f, field.span())?;
                match field.default() {
                    Some(default) => {
                        f.write_str(" = ")?;
                        write_typed_expr(f, types, default)?;
                    }
                    None => f.write_str(" required")?,
                }
            }
        }
        for context in &self.contexts {
            write!(f, "\ncontext {} ", context.id())?;
            if context.is_public() {
                f.write_str("pub ")?;
            }
            write!(f, "{}: {}", context.name(), types.label(context.ty()))?;
            if let Some(file) = context.file() {
                write!(f, " file={}", format_path(file))?;
            }
            f.write_str(" ")?;
            write_span(f, context.span())?;
            match context.default() {
                Some(default) => {
                    f.write_str(" = ")?;
                    write_typed_expr(f, types, default)?;
                }
                None => f.write_str(" = default")?,
            }
        }
        for theme in &self.themes {
            write!(f, "\ntheme {} ", theme.id())?;
            if theme.is_public() {
                f.write_str("pub ")?;
            }
            f.write_str(theme.name())?;
            if let Some(file) = theme.file() {
                write!(f, " file={}", format_path(file))?;
            }
            f.write_str(" ")?;
            write_span(f, theme.span())?;
            for entry in theme.entries() {
                write!(f, "\n  token {} = ", entry.token().name())?;
                match entry.value() {
                    ThemeTokenValue::Color(color) => write_color(f, color)?,
                    ThemeTokenValue::Number(value) => write_f32(f, value)?,
                }
                f.write_str(" ")?;
                write_span(f, entry.span())?;
            }
        }
        for comp in &self.components {
            write!(f, "\ncomponent {} ", comp.id())?;
            if comp.is_public() {
                f.write_str("pub ")?;
            }
            f.write_str(comp.name())?;
            if let Some(file) = comp.file() {
                if self.entry_file() != Some(file) {
                    write!(f, " file={}", format_path(file))?;
                }
            }
            f.write_str(" ")?;
            write_span(f, comp.span())?;
            for field in comp.fields() {
                write!(
                    f,
                    "\n  field {} {} {}: {} ",
                    field.id(),
                    field_kind_label(field.kind()),
                    field.name(),
                    types.label(field.ty())
                )?;
                write_span(f, field.span())?;
                if field.kind() == FieldKind::Inject {
                    if let Some(ctx_id) = field.context() {
                        write!(f, " from {ctx_id}")?;
                    }
                    continue;
                }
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
                        write_typed_expr(f, types, init)?;
                    }
                    None => f.write_str(" = default")?,
                }
            }
            for provide in comp.provides() {
                let ctx = self.context(provide.context());
                write!(f, "\n  provide {} {} = ", provide.context(), ctx.name())?;
                write_typed_expr(f, types, provide.expr())?;
                f.write_str(" ")?;
                write_span(f, provide.span())?;
            }
            if let Some(theme) = comp.theme() {
                f.write_str("\n  theme = ")?;
                write_typed_expr(f, types, theme.expr())?;
                f.write_str(" ")?;
                write_span(f, theme.span())?;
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
                if !action.params().is_empty() {
                    f.write_str("|")?;
                    for (idx, param) in action.params().iter().enumerate() {
                        if idx > 0 {
                            f.write_str(", ")?;
                        }
                        write!(
                            f,
                            "{} {}: {} ",
                            param.id(),
                            param.name(),
                            types.label(param.ty())
                        )?;
                        write_span(f, param.span())?;
                    }
                    f.write_str("| ")?;
                }
                write_span(f, action.span())?;
                f.write_str(" [")?;
                for (idx, stmt) in action.statements().iter().enumerate() {
                    if idx > 0 {
                        f.write_str(", ")?;
                    }
                    match stmt {
                        ActionStmt::Assign(assign) => {
                            write!(f, "{} = ", assign.target())?;
                            write_typed_expr(f, types, assign.value())?;
                            f.write_str(" ")?;
                            write_span(f, assign.span())?;
                        }
                        ActionStmt::Invoke(inv) => {
                            write!(f, "call {}(", inv.callee())?;
                            for (arg_idx, arg) in inv.args().iter().enumerate() {
                                if arg_idx > 0 {
                                    f.write_str(", ")?;
                                }
                                write_typed_expr(f, types, arg)?;
                            }
                            f.write_str(") ")?;
                            write_span(f, inv.span())?;
                        }
                    }
                }
                f.write_str("]")?;
            }
            if let Some((action_id, span)) = comp.on_mount {
                write!(f, "\n  hook on_mount {action_id} ")?;
                write_span(f, span)?;
            }
            if let Some((action_id, span)) = comp.on_unmount {
                write!(f, "\n  hook on_unmount {action_id} ")?;
                write_span(f, span)?;
            }
            for &root_id in comp.view_roots() {
                write_node_tree(f, self, comp, root_id, 1)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_style_overlay_matches_resolved_style_overlay_slot_for_slot() {
        let base_resolved = ResolvedStyle {
            padding_x: Some(StyleLength::Px(1.0)),
            padding_y: Some(StyleLength::Px(2.0)),
            width: Some(StyleLength::Px(3.0)),
            height: Some(StyleLength::Px(4.0)),
            bg: Some(StyleFill::Color(StyleColor::Literal(Rgba8([1, 2, 3, 255])))),
            hover_bg: Some(StyleFill::Color(StyleColor::Literal(Rgba8([4, 5, 6, 255])))),
            radius: Some(StyleNumber::Literal(5.0)),
            border: Some(Border {
                width: StyleNumber::Literal(1.0),
                color: StyleColor::Literal(Rgba8([7, 8, 9, 255])),
            }),
            size: Some(StyleLength::Px(12.0)),
            weight: Some(StyleWeight::Regular),
            color: Some(StyleColor::Literal(Rgba8([10, 11, 12, 255]))),
            grow: Some(StyleNumber::Literal(1.0)),
            shrink: Some(StyleNumber::Literal(0.0)),
            min_width: Some(StyleNumber::Literal(10.0)),
            max_width: Some(StyleNumber::Literal(20.0)),
            min_height: Some(StyleNumber::Literal(30.0)),
            max_height: Some(StyleNumber::Literal(40.0)),
            opacity: Some(StyleNumber::Literal(0.5)),
            clip: Some(false),
            shadow: Some(StyleShadow {
                x: StyleNumber::Literal(1.0),
                y: StyleNumber::Literal(2.0),
                blur: StyleNumber::Literal(3.0),
                color: StyleColor::Literal(Rgba8([13, 14, 15, 255])),
            }),
        };
        let next_resolved = ResolvedStyle {
            padding_x: Some(StyleLength::Token(ThemeToken::ButtonPadding)),
            padding_y: Some(StyleLength::Px(22.0)),
            width: Some(StyleLength::Px(33.0)),
            height: Some(StyleLength::Px(44.0)),
            bg: Some(StyleFill::Color(StyleColor::Token(ThemeToken::Accent))),
            hover_bg: Some(StyleFill::Color(StyleColor::Token(
                ThemeToken::ButtonHoverBg,
            ))),
            radius: Some(StyleNumber::Token(ThemeToken::ButtonRadius)),
            border: Some(Border {
                width: StyleNumber::Token(ThemeToken::Gap),
                color: StyleColor::Token(ThemeToken::Border),
            }),
            size: Some(StyleLength::Token(ThemeToken::FontSize)),
            weight: Some(StyleWeight::Bold),
            color: Some(StyleColor::Token(ThemeToken::OnAccent)),
            grow: Some(StyleNumber::Literal(2.0)),
            shrink: Some(StyleNumber::Literal(3.0)),
            min_width: Some(StyleNumber::Literal(110.0)),
            max_width: Some(StyleNumber::Literal(220.0)),
            min_height: Some(StyleNumber::Literal(330.0)),
            max_height: Some(StyleNumber::Literal(440.0)),
            opacity: Some(StyleNumber::Literal(0.25)),
            clip: Some(true),
            shadow: Some(StyleShadow {
                x: StyleNumber::Token(ThemeToken::Gap),
                y: StyleNumber::Literal(22.0),
                blur: StyleNumber::Literal(33.0),
                color: StyleColor::Token(ThemeToken::Accent),
            }),
        };

        let base_node = NodeStyle::from_static(base_resolved);
        let next_node = NodeStyle::from_static(next_resolved);
        assert!(!base_node.is_empty());
        assert!(NodeStyle::default().is_empty());

        // Overlaying onto empty populates every slot.
        let mut onto_empty = NodeStyle::default();
        onto_empty.overlay(base_node);
        assert_eq!(onto_empty, base_node);

        // Overlaying empty onto populated preserves every slot.
        let mut keep_all = base_node;
        keep_all.overlay(NodeStyle::default());
        assert_eq!(keep_all, base_node);

        // Overlaying a full patch replaces every slot and matches `ResolvedStyle::overlay`.
        let mut full_node = base_node;
        full_node.overlay(next_node);
        let mut full_resolved = base_resolved;
        full_resolved.overlay(next_resolved);
        assert_eq!(full_node, next_node);
        assert_eq!(full_node, NodeStyle::from_static(full_resolved));

        // Overlaying each slot individually replaces only that slot and matches `ResolvedStyle`.
        let singles: [ResolvedStyle; 20] = [
            ResolvedStyle {
                padding_x: next_resolved.padding_x,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                padding_y: next_resolved.padding_y,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                width: next_resolved.width,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                height: next_resolved.height,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                bg: next_resolved.bg,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                hover_bg: next_resolved.hover_bg,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                radius: next_resolved.radius,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                border: next_resolved.border,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                size: next_resolved.size,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                weight: next_resolved.weight,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                color: next_resolved.color,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                grow: next_resolved.grow,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                shrink: next_resolved.shrink,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                min_width: next_resolved.min_width,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                max_width: next_resolved.max_width,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                min_height: next_resolved.min_height,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                max_height: next_resolved.max_height,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                opacity: next_resolved.opacity,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                clip: next_resolved.clip,
                ..ResolvedStyle::default()
            },
            ResolvedStyle {
                shadow: next_resolved.shadow,
                ..ResolvedStyle::default()
            },
        ];
        for (slot_idx, patch) in singles.into_iter().enumerate() {
            let patch_node = NodeStyle::from_static(patch);
            assert!(!patch_node.is_empty(), "slot {slot_idx} must not be empty");
            let mut got_node = base_node;
            got_node.overlay(patch_node);
            assert_ne!(got_node, base_node, "slot {slot_idx} did not change");
            let mut got_resolved = base_resolved;
            got_resolved.overlay(patch);
            assert_eq!(
                got_node,
                NodeStyle::from_static(got_resolved),
                "slot {slot_idx} diverged from ResolvedStyle::overlay"
            );
        }

        // Binding length slots in base are replaced by static length slots and preserved by None.
        let b0 = BindingId::new(0);
        let bound_base = NodeStyle::new(
            Some(NodeLength::Binding(b0)),
            Some(NodeLength::Binding(b0)),
            Some(NodeLength::Binding(b0)),
            Some(NodeLength::Binding(b0)),
            None,
            None,
            None,
            None,
            Some(NodeLength::Binding(b0)),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        let mut bound_overlaid = bound_base;
        bound_overlaid.overlay(next_node);
        assert_eq!(bound_overlaid, next_node);
    }
}
