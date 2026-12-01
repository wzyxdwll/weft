pub mod ast;
pub mod lexer;
pub mod parser;

pub use ast::{
    parse_string_segments, AssignStmt, BinOp, ComponentDecl, Document, ElementNode, Expr,
    FieldDecl, FieldKind, NamedArg, StringSegment, ViewBlockState,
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
    pub message: String,
    pub span: Span,
}

impl Diagnostic {
    pub fn new(message: impl Into<String>, span: Span) -> Self {
        Self {
            message: message.into(),
            span,
        }
    }
}
