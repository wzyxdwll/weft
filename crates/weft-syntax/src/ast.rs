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
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Ident(String),
    String(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    ActionBlock(Vec<AssignStmt>),
}

impl Expr {
    /// Collect all identifier references inside this expression, including `{ident}` interpolations in strings.
    pub fn collect_identifiers(&self, out: &mut Vec<String>) {
        let mut stack = vec![self];
        while let Some(expr) = stack.pop() {
            match expr {
                Expr::Ident(name) => out.push(name.clone()),
                Expr::String(s) => extract_interpolations(s, out),
                Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) => {}
                Expr::Binary { lhs, rhs, .. } => {
                    stack.push(rhs);
                    stack.push(lhs);
                }
                Expr::ActionBlock(stmts) => {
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
    Interpolation(&'a str),
}

/// Single source of truth for splitting a `.wf` string into literal segments and `{ident}`
/// interpolations. Shared by AST identifier collection, compiler validation, and runtime evaluation.
/// Non-identifier braces such as `{}` are preserved verbatim as literals.
pub fn parse_string_segments(s: &str) -> Vec<StringSegment<'_>> {
    let mut segments = Vec::new();
    let mut rest = s;
    while let Some(open) = rest.find('{') {
        if open > 0 {
            segments.push(StringSegment::Literal(&rest[..open]));
        }
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find('}') {
            let raw_inside = &after_open[..close];
            let trimmed = raw_inside.trim();
            if is_valid_ident(trimmed) {
                segments.push(StringSegment::Interpolation(trimmed));
            } else {
                segments.push(StringSegment::Literal(&rest[open..open + 1 + close + 1]));
            }
            rest = &after_open[close + 1..];
        } else {
            segments.push(StringSegment::Literal(&rest[open..]));
            return segments;
        }
    }
    if !rest.is_empty() {
        segments.push(StringSegment::Literal(rest));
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

fn extract_interpolations(s: &str, out: &mut Vec<String>) {
    for seg in parse_string_segments(s) {
        if let StringSegment::Interpolation(ident) = seg {
            out.push(ident.to_string());
        }
    }
}
