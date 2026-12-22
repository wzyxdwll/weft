pub mod ast;
pub mod lexer;
pub mod parser;

pub use ast::{
    parse_string_segments, ActionBlock, ActionParam, ActionStmt, AssignStmt, BinOp, CallArg,
    CallExpr, CallStmt, CompareOp, ComponentDecl, ContextDecl, Document, ElementNode, Expr,
    ExprKind, FieldDecl, FieldKind, ForNode, HookDecl, HookKind, IfBranch, IfExpr, IfExprBranch,
    IfNode, IfStyle, IfStyleBranch, ImportDecl, LogicOp, MethodCallExpr, NamedArg, Node,
    ProvideDecl, RecordDecl, RecordFieldDecl, Rgba8, SlotNode, SlotNodeKind, StringLiteral,
    StringSegment, StringSourceMap, StyleDecl, StyleEntry, StyleValue, ThemeDecl, ThemeEntry,
    ThemeMemberDecl, TypeExpr, TypeExprKind, UnaryOp, ViewBlockState,
};
pub use lexer::{Lexer, Token, TokenKind};
pub use parser::{
    parse, parse_with_max_depth, ParseOutput, DEFAULT_MAX_NESTING_DEPTH, HARD_MAX_NESTING_DEPTH,
};

/// Byte offset range in a `.wf` source file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub fn merge(self, other: Span) -> Span {
        Span {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }
}

/// Syntax diagnostic emitted by the lexer or parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// Stable machine-readable category, independent of the human-facing message.
    pub code: &'static str,
    pub message: String,
    pub span: Span,
    /// Root-relative module identity assigned by file-aware analysis.
    pub file: Option<std::sync::Arc<std::path::Path>>,
}

impl Diagnostic {
    pub fn new(message: impl Into<String>, span: Span) -> Self {
        Self::coded("syntax.expected", message, span)
    }

    pub fn coded(code: &'static str, message: impl Into<String>, span: Span) -> Self {
        Self {
            code,
            message: message.into(),
            span,
            file: None,
        }
    }
}
