use crate::Span;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Document {
    pub components: Vec<ComponentDecl>,
    pub styles: Vec<StyleDecl>,
    pub imports: Vec<ImportDecl>,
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

#[derive(Debug, Clone, PartialEq)]
pub enum StyleValue {
    Number(f64),
    Color(Rgba8),
    Name(String),
    Bool(bool),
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
    pub fields: Vec<FieldDecl>,
    pub view_state: ViewBlockState,
    pub view: Vec<ElementNode>,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    Prop,
    State,
    Derived,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldDecl {
    pub kind: FieldKind,
    pub name: String,
    pub ty: Option<String>,
    pub init: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ElementNode {
    pub tag: String,
    pub positional_args: Vec<Expr>,
    pub named_args: Vec<NamedArg>,
    pub modifiers: Vec<StyleEntry>,
    pub children: Vec<ElementNode>,
    pub span: Span,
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

#[derive(Debug, Clone, PartialEq)]
pub struct AssignStmt {
    pub target: String,
    pub target_span: Span,
    pub value: Expr,
    pub span: Span,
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
    ActionBlock(Vec<AssignStmt>),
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
                ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Error => {}
                ExprKind::Binary { lhs, rhs, .. } => {
                    stack.push(rhs);
                    stack.push(lhs);
                }
                ExprKind::ActionBlock(stmts) => {
                    for stmt in stmts.iter().rev() {
                        stack.push(&stmt.value);
                    }
                    for stmt in stmts {
                        out.push(stmt.target.clone());
                    }
                }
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
