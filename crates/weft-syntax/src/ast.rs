use crate::Span;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Document {
    pub components: Vec<ComponentDecl>,
    pub styles: Vec<StyleDecl>,
    pub themes: Vec<ThemeDecl>,
    pub records: Vec<RecordDecl>,
    pub contexts: Vec<ContextDecl>,
    pub imports: Vec<ImportDecl>,
}

/// A file-level `context` declaration: `[pub] context name: type [= default]`.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextDecl {
    pub name: String,
    pub name_span: Span,
    pub public: bool,
    pub ty: TypeExpr,
    pub default: Option<Expr>,
    pub span: Span,
}

/// A file-level `record` declaration with named, typed fields.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordDecl {
    pub name: String,
    pub name_span: Span,
    pub public: bool,
    pub fields: Vec<RecordFieldDecl>,
    pub span: Span,
}

/// One `name: type [= default]` entry of a record declaration.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordFieldDecl {
    pub name: String,
    pub name_span: Span,
    pub ty: TypeExpr,
    pub default: Option<Expr>,
    pub span: Span,
}

/// A parsed type annotation.
#[derive(Debug, Clone, PartialEq)]
pub struct TypeExpr {
    pub kind: TypeExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeExprKind {
    /// A bare type name such as `int` or a record name.
    Name(String),
    /// `name<arg, ...>`; the grammar admits one argument and more are kept for diagnostics.
    Generic { name: String, args: Vec<TypeExpr> },
    /// `action` or `action(T, ...)`.
    Action(Vec<TypeExpr>),
    /// A malformed annotation that the parser has already reported. It names no type, so the
    /// compiler reports nothing more for it.
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImportDecl {
    pub path: String,
    pub names: Vec<(String, Span)>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StyleDecl {
    pub name: String,
    pub public: bool,
    pub entries: Vec<StyleEntry>,
    pub span: Span,
}

/// A file-level `theme` declaration: `[pub] theme name { { token: value } }`.
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeDecl {
    pub name: String,
    pub name_span: Span,
    pub public: bool,
    pub entries: Vec<ThemeEntry>,
    pub span: Span,
}

/// One `name: value` entry inside a [`ThemeDecl`].
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeEntry {
    pub name: String,
    pub name_span: Span,
    pub value: StyleValue,
    pub span: Span,
}

/// One ordered property write, shared by style blocks and element modifiers.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleEntry {
    pub name: String,
    pub args: Vec<StyleValue>,
    pub span: Span,
}

/// Straight sRGB bytes in red, green, blue, alpha order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba8(pub [u8; 4]);

/// One `if` or `else if` branch of a conditional style modifier ([`IfStyle`]).
#[derive(Debug, Clone, PartialEq)]
pub struct IfStyleBranch {
    pub condition: Expr,
    pub style: String,
    pub style_span: Span,
}

/// A conditional style argument of `.use(...)`:
/// `if cond { name } { else if cond { name } } [ else { name } ]`.
/// Boxed in [`StyleValue`] to keep every style value small, with a flat `branches` vector so
/// parsing and dropping a long chain never recurses per branch.
#[derive(Debug, Clone, PartialEq)]
pub struct IfStyle {
    pub branches: Vec<IfStyleBranch>,
    pub else_style: Option<(String, Span)>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StyleValue {
    Number(f64),
    Color(Rgba8),
    Name(String),
    Bool(bool),
    Token {
        name: String,
        span: Span,
    },
    If(Box<IfStyle>),
    /// `name(atom, ...)`, such as a gradient. `args` holds atoms only: a call does not contain
    /// another one. Which names exist is the compiler's business.
    Call {
        name: String,
        name_span: Span,
        args: Vec<StyleValue>,
        span: Span,
    },
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewBlockState {
    Missing,
    Malformed,
    Present,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ComponentDecl {
    pub name: String,
    pub name_span: Span,
    pub public: bool,
    pub fields: Vec<FieldDecl>,
    pub provides: Vec<ProvideDecl>,
    pub themes: Vec<ThemeMemberDecl>,
    pub hooks: Vec<HookDecl>,
    pub view_state: ViewBlockState,
    pub view: Vec<Node>,
    pub span: Span,
}

/// A component-level `theme = expr` member.
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeMemberDecl {
    pub value: Expr,
    pub span: Span,
}

/// Kind of component lifecycle hook (`on_mount` or `on_unmount`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookKind {
    Mount,
    Unmount,
}

/// A component-level lifecycle hook member: `( "on_mount" | "on_unmount" ) action`.
#[derive(Debug, Clone, PartialEq)]
pub struct HookDecl {
    pub kind: HookKind,
    pub keyword_span: Span,
    pub block: ActionBlock,
    pub block_span: Span,
    pub span: Span,
}

/// A component-level `provide name = expr` member.
#[derive(Debug, Clone, PartialEq)]
pub struct ProvideDecl {
    pub name: String,
    pub name_span: Span,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    Prop,
    State,
    Derived,
    Inject,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldDecl {
    pub kind: FieldKind,
    pub name: String,
    pub name_span: Span,
    pub ty: Option<TypeExpr>,
    pub init: Option<Expr>,
    pub span: Span,
}

/// One node inside a `view` block, element child block, slot content block, or control-flow body.
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Element(ElementNode),
    Slot(SlotNode),
    If(IfNode),
    For(ForNode),
}

impl Node {
    pub const fn span(&self) -> Span {
        match self {
            Self::Element(el) => el.span,
            Self::Slot(slot) => slot.span,
            Self::If(node) => node.span,
            Self::For(node) => node.span,
        }
    }

    pub fn as_element(&self) -> Option<&ElementNode> {
        match self {
            Self::Element(el) => Some(el),
            _ => None,
        }
    }

    pub fn as_slot(&self) -> Option<&SlotNode> {
        match self {
            Self::Slot(slot) => Some(slot),
            _ => None,
        }
    }

    pub fn as_if(&self) -> Option<&IfNode> {
        match self {
            Self::If(node) => Some(node),
            _ => None,
        }
    }

    pub fn as_for(&self) -> Option<&ForNode> {
        match self {
            Self::For(node) => Some(node),
            _ => None,
        }
    }
}

/// One `if` or `else if` branch of an [`IfNode`].
#[derive(Debug, Clone, PartialEq)]
pub struct IfBranch {
    /// Bound pattern name for `if some(name) = expr`, or `None` for a boolean condition.
    pub pattern: Option<(String, Span)>,
    pub condition: Expr,
    pub children: Vec<Node>,
    pub span: Span,
}

/// Conditional view node: `if cond { ... } [ else if cond { ... } ]* [ else { ... } ]`.
#[derive(Debug, Clone, PartialEq)]
pub struct IfNode {
    pub branches: Vec<IfBranch>,
    pub else_children: Option<Vec<Node>>,
    pub else_span: Option<Span>,
    pub span: Span,
}

/// Repeated view node: `for item [, index] in list [key expr] { ... }`.
#[derive(Debug, Clone, PartialEq)]
pub struct ForNode {
    pub item: String,
    pub item_span: Span,
    pub index: Option<(String, Span)>,
    pub list: Expr,
    pub key: Option<Expr>,
    pub children: Vec<Node>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ElementNode {
    pub tag: String,
    pub tag_span: Span,
    pub positional_args: Vec<Expr>,
    pub named_args: Vec<NamedArg>,
    pub modifiers: Vec<StyleEntry>,
    pub children: Vec<Node>,
    pub span: Span,
}

/// A `slot`, `slot(name)`, or `slot(name) { ... }` node in view position.
#[derive(Debug, Clone, PartialEq)]
pub struct SlotNode {
    pub kind: SlotNodeKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SlotNodeKind {
    /// Bare `slot` (`None`) or `slot(name)` (`Some((name, name_span))`).
    Outlet { name: Option<(String, Span)> },
    /// `slot(name) { children }`.
    Provider {
        name: String,
        name_span: Span,
        children: Vec<Node>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct NamedArg {
    pub name: String,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
}

/// Prefix operators: arithmetic negation and boolean not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
}

/// Non-associative comparison operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// Short-circuiting boolean operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogicOp {
    And,
    Or,
}

/// A `Name(args)` call. Boxed in [`ExprKind`] to keep every expression node small.
#[derive(Debug, Clone, PartialEq)]
pub struct CallExpr {
    pub name: String,
    pub name_span: Span,
    pub args: Vec<CallArg>,
}

/// A `target.name(args)` call. Boxed in [`ExprKind`] to keep every expression node small.
#[derive(Debug, Clone, PartialEq)]
pub struct MethodCallExpr {
    pub target: Expr,
    pub name: String,
    pub name_span: Span,
    pub args: Vec<CallArg>,
}

/// One argument of a call or method call, optionally named (`name: value`).
#[derive(Debug, Clone, PartialEq)]
pub struct CallArg {
    pub name: Option<(String, Span)>,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssignStmt {
    pub target: String,
    pub target_span: Span,
    pub value: Expr,
    pub span: Span,
}

/// One parameter name declared in an action block's `|a, b|` header.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionParam {
    pub name: String,
    pub span: Span,
}

/// A `name(args)` callback invocation statement inside an action block.
#[derive(Debug, Clone, PartialEq)]
pub struct CallStmt {
    pub callee: String,
    pub callee_span: Span,
    pub args: Vec<CallArg>,
    pub span: Span,
}

/// One statement inside an [`ActionBlock`]: an assignment or a callback invocation.
#[derive(Debug, Clone, PartialEq)]
pub enum ActionStmt {
    Assign(AssignStmt),
    Call(CallStmt),
}

/// An inline action block `[ "|" params "|" ] "{" statements "}"`. Boxed in [`ExprKind`]
/// to keep every expression node small.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionBlock {
    pub params: Vec<ActionParam>,
    /// Byte span of the parameter list (`|...|` or `||`), if written.
    pub params_span: Option<Span>,
    pub stmts: Vec<ActionStmt>,
}

/// Source-byte range of one decoded escape sequence inside a string literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EscapeSpan {
    pub(crate) dec_start: usize,
    pub(crate) dec_end: usize,
    pub(crate) src_start: usize,
    pub(crate) src_end: usize,
}

/// Mapping from decoded string-literal byte offsets back to raw UTF-8 byte offsets
/// in the owning `.wf` source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StringSourceMap {
    /// Byte offset immediately after the opening `"` in the source file.
    content_start: usize,
    /// Escape sequences in ascending decoded byte-offset order.
    escapes: Vec<EscapeSpan>,
}

impl StringSourceMap {
    pub(crate) fn new(content_start: usize, escapes: Vec<EscapeSpan>) -> Self {
        Self {
            content_start,
            escapes,
        }
    }

    /// Map a half-open byte range `[dec_start, dec_end)` in the decoded string back
    /// to its raw UTF-8 byte [`Span`] in the original source file.
    pub fn map_range(&self, dec_start: usize, dec_end: usize) -> Span {
        let start_idx = self.escapes.partition_point(|e| e.dec_end <= dec_start);
        let src_start = match self.escapes.get(start_idx) {
            Some(esc) if esc.dec_start <= dec_start => esc.src_start,
            _ if start_idx == 0 => self.content_start + dec_start,
            _ => {
                let prev = self.escapes[start_idx - 1];
                prev.src_end + (dec_start - prev.dec_end)
            }
        };
        let src_end = if dec_end <= dec_start {
            src_start
        } else {
            let end_idx = self.escapes.partition_point(|e| e.dec_start < dec_end);
            if end_idx == 0 {
                self.content_start + dec_end
            } else {
                let prev = self.escapes[end_idx - 1];
                if dec_end <= prev.dec_end {
                    prev.src_end
                } else {
                    prev.src_end + (dec_end - prev.dec_end)
                }
            }
        };
        Span::new(src_start, src_end)
    }
}

/// Decoded `.wf` string literal paired with an optional source-offset map for template references.
#[derive(Clone, PartialEq, Eq)]
pub struct StringLiteral {
    pub value: String,
    pub source_map: Option<StringSourceMap>,
}

impl std::fmt::Debug for StringLiteral {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self.value.as_str(), f)
    }
}

impl StringLiteral {
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            source_map: None,
        }
    }

    pub fn from_source(value: String, source_map: StringSourceMap) -> Self {
        Self {
            value,
            source_map: Some(source_map),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.value
    }

    pub fn segments(&self) -> Vec<StringSegment<'_>> {
        parse_string_segments(&self.value, self.source_map.as_ref())
    }
}

impl From<String> for StringLiteral {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&str> for StringLiteral {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

/// One `if` or `else if` branch of a conditional expression ([`IfExpr`]).
#[derive(Debug, Clone, PartialEq)]
pub struct IfExprBranch {
    pub condition: Expr,
    pub value: Expr,
}

/// A conditional expression: `if cond { value } { else if cond { value } } else { value }`.
/// Boxed in [`ExprKind`] to keep every expression node small, with a flat `branches` vector so
/// parsing and dropping a long chain never recurses per branch.
#[derive(Debug, Clone, PartialEq)]
pub struct IfExpr {
    pub branches: Vec<IfExprBranch>,
    pub else_value: Expr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Ident(String),
    String(StringLiteral),
    Int(i64),
    Float(f64),
    Bool(bool),
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Unary {
        op: UnaryOp,
        operand: Box<Expr>,
    },
    Compare {
        op: CompareOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Logical {
        op: LogicOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    ActionBlock(Box<ActionBlock>),
    /// `none`.
    None,
    /// `some(args)`: parsed with the call-argument grammar so the compiler diagnoses arity and
    /// named arguments.
    Some(Vec<CallArg>),
    /// `[a, b, c]`.
    List(Vec<Expr>),
    /// `Name(args)`: a record construction in expression position.
    Call(Box<CallExpr>),
    /// `target.name`.
    Field {
        target: Box<Expr>,
        name: String,
        name_span: Span,
    },
    /// `target.name(args)`.
    MethodCall(Box<MethodCallExpr>),
    /// `if cond { value } { else if cond { value } } else { value }`.
    If(Box<IfExpr>),
    Error,
}

impl Expr {
    pub fn new(kind: ExprKind, span: Span) -> Self {
        Self { kind, span }
    }

    /// Collect all identifier references inside this expression, including `{ident}` interpolations in strings.
    pub fn collect_identifiers(&self, out: &mut Vec<String>) {
        let mut stack = vec![self];
        while let Some(expr) = stack.pop() {
            match &expr.kind {
                ExprKind::Ident(name) => out.push(name.clone()),
                ExprKind::String(s) => extract_interpolations(s, out),
                ExprKind::Int(_)
                | ExprKind::Float(_)
                | ExprKind::Bool(_)
                | ExprKind::None
                | ExprKind::Error => {}
                ExprKind::Binary { lhs, rhs, .. }
                | ExprKind::Compare { lhs, rhs, .. }
                | ExprKind::Logical { lhs, rhs, .. } => {
                    stack.push(rhs);
                    stack.push(lhs);
                }
                ExprKind::Unary { operand, .. } => stack.push(operand),
                ExprKind::Some(args) => {
                    stack.extend(args.iter().rev().map(|a| &a.value));
                }
                ExprKind::List(items) => stack.extend(items.iter().rev()),
                ExprKind::Call(call) => {
                    stack.extend(call.args.iter().rev().map(|a| &a.value));
                }
                ExprKind::Field { target, .. } => stack.push(target),
                ExprKind::MethodCall(call) => {
                    stack.extend(call.args.iter().rev().map(|a| &a.value));
                    stack.push(&call.target);
                }
                ExprKind::If(cond_expr) => {
                    stack.push(&cond_expr.else_value);
                    for branch in cond_expr.branches.iter().rev() {
                        stack.push(&branch.value);
                        stack.push(&branch.condition);
                    }
                }
                // Action blocks are deferred event handlers, not eager dependencies of the
                // enclosing expression.
                ExprKind::ActionBlock(_) => {}
            }
        }
    }
}

/// Parsed segment of a `.wf` string template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StringSegment<'a> {
    Literal(&'a str),
    Interpolation { name: &'a str, span: Span },
}

/// Single source of truth for splitting a `.wf` string into literal segments and `{ident}`
/// interpolations with source byte spans (or decoded byte offsets when `source_map` is `None`).
/// Shared by AST identifier collection, compiler validation, and runtime evaluation.
/// Non-identifier braces such as `{}` are preserved verbatim as literals.
pub fn parse_string_segments<'a>(
    s: &'a str,
    source_map: Option<&StringSourceMap>,
) -> Vec<StringSegment<'a>> {
    let mut segments = Vec::new();
    let mut offset = 0usize;
    while let Some(rel_open) = s[offset..].find('{') {
        let open = offset + rel_open;
        if rel_open > 0 {
            segments.push(StringSegment::Literal(&s[offset..open]));
        }
        let after_open = open + 1;
        if let Some(rel_close) = s[after_open..].find('}') {
            let close = after_open + rel_close;
            let raw_inside = &s[after_open..close];
            let trimmed_start = raw_inside.trim_start();
            let leading_ws = raw_inside.len() - trimmed_start.len();
            let trimmed = trimmed_start.trim_end();
            if is_valid_ident(trimmed) {
                let dec_start = after_open + leading_ws;
                let dec_end = dec_start + trimmed.len();
                let span = match source_map {
                    Some(map) => map.map_range(dec_start, dec_end),
                    None => Span::new(dec_start, dec_end),
                };
                segments.push(StringSegment::Interpolation {
                    name: trimmed,
                    span,
                });
            } else {
                segments.push(StringSegment::Literal(&s[open..close + 1]));
            }
            offset = close + 1;
        } else {
            segments.push(StringSegment::Literal(&s[open..]));
            return segments;
        }
    }
    if offset < s.len() {
        segments.push(StringSegment::Literal(&s[offset..]));
    }
    segments
}

fn is_valid_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn extract_interpolations(s: &StringLiteral, out: &mut Vec<String>) {
    for seg in s.segments() {
        if let StringSegment::Interpolation { name, .. } = seg {
            out.push(name.to_string());
        }
    }
}
