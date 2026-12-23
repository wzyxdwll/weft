use crate::{
    ActionBlock, ActionParam, ActionStmt, AssignStmt, BinOp, CallArg, CallExpr, CallStmt,
    CompareOp, ComponentDecl, ContextDecl, Diagnostic, Document, ElementNode, Expr, ExprKind,
    FieldDecl, FieldKind, ForNode, HookDecl, HookKind, IfBranch, IfExpr, IfExprBranch, IfNode,
    IfStyle, IfStyleBranch, ImportDecl, Lexer, LogicOp, MethodCallExpr, NamedArg, Node,
    ProvideDecl, RecordDecl, RecordFieldDecl, SlotNode, SlotNodeKind, Span, StyleDecl, StyleEntry,
    StyleValue, ThemeDecl, ThemeEntry, ThemeMemberDecl, Token, TokenKind, TypeExpr, TypeExprKind,
    UnaryOp, ViewBlockState,
};

/// Default maximum syntactic nesting depth and AST expression height allowed by the parser.
pub const DEFAULT_MAX_NESTING_DEPTH: usize = 64;
/// Hard upper bound enforced by [`parse_with_max_depth`] so recursive parsing and AST drop
/// remain safe on default native thread stacks even if a caller passes a huge `max_depth`.
pub const HARD_MAX_NESTING_DEPTH: usize = 256;

#[derive(Debug, Clone)]
pub struct ParseOutput {
    pub document: Document,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn parse(src: &str) -> ParseOutput {
    parse_with_max_depth(src, DEFAULT_MAX_NESTING_DEPTH)
}

/// Parse `.wf` source with an explicit maximum nesting depth and AST height limit,
/// clamped to `1..=HARD_MAX_NESTING_DEPTH` so recursive descent and AST `Drop` never
/// overflow the native stack.
pub fn parse_with_max_depth(src: &str, max_depth: usize) -> ParseOutput {
    let (tokens, lex_diagnostics) = Lexer::new(src).tokenize();
    let mut parser = Parser {
        tokens,
        pos: 0,
        lex_diagnostics,
        parse_diagnostics: Vec::new(),
        depth: 0,
        max_depth: max_depth.clamp(1, HARD_MAX_NESTING_DEPTH),
        allow_brace_expr: true,
    };
    let document = parser.parse_document();
    let mut diagnostics = parser.lex_diagnostics;
    diagnostics.extend(parser.parse_diagnostics);
    ParseOutput {
        document,
        diagnostics,
    }
}

const PREC_OR: u8 = 1;
const PREC_AND: u8 = 2;
const PREC_COMPARE: u8 = 3;
const PREC_ADD: u8 = 4;
const PREC_MUL: u8 = 5;

#[derive(Clone, Copy)]
enum BinaryKind {
    Arith(BinOp),
    Compare(CompareOp),
    Logic(LogicOp),
}

#[inline(never)]
fn binary_expr_kind(kind: BinaryKind, lhs: Expr, rhs: Expr) -> ExprKind {
    let (lhs, rhs) = (Box::new(lhs), Box::new(rhs));
    match kind {
        BinaryKind::Arith(op) => ExprKind::Binary { op, lhs, rhs },
        BinaryKind::Compare(op) => ExprKind::Compare { op, lhs, rhs },
        BinaryKind::Logic(op) => ExprKind::Logical { op, lhs, rhs },
    }
}

/// Nest the stored prefix operators around `expr`, innermost (last written) first.
#[inline(never)]
fn wrap_prefixes(
    mut expr: Expr,
    mut outer: Span,
    mut prefixes: Vec<(UnaryOp, Span)>,
) -> (Expr, Span) {
    while let Some((op, op_span)) = prefixes.pop() {
        let span = op_span.merge(outer);
        expr = Expr::new(
            ExprKind::Unary {
                op,
                operand: Box::new(expr),
            },
            span,
        );
        outer = span;
    }
    (expr, outer)
}

/// Whether `kind` is a reserved keyword token that cannot be used as an identifier.
fn is_reserved_word(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Component
            | TokenKind::Prop
            | TokenKind::State
            | TokenKind::Derived
            | TokenKind::View
            | TokenKind::If
            | TokenKind::Else
            | TokenKind::For
            | TokenKind::In
            | TokenKind::None
            | TokenKind::Some
            | TokenKind::BoolLit(_)
    )
}

/// One `.name` or `.name(args)` step of a postfix chain, before the nodes are built.
struct PostfixStep {
    name: String,
    name_span: Span,
    args: Option<Vec<CallArg>>,
    end: Span,
}

/// Running height of a postfix chain and the first step that exceeds the height limit.
struct PostfixState {
    height: usize,
    offender: Option<Span>,
}

/// Stage of an iterative conditional expression parse.
#[derive(Clone, Copy)]
enum IfExprPhase {
    StartBranch,
    BranchBlock,
    AfterBranch,
    AfterElse,
    Done,
}

/// Which subexpression slot `parse_if_expr` is currently parsing via `parse_expr`.
#[derive(Clone, Copy)]
enum IfExprSlot {
    Cond,
    BranchValue,
    ElseValue,
}

/// Heap-allocated state for `parse_if_expr` so the recursive frame stays small.
struct IfExprState {
    start: Span,
    end: Span,
    prev_allow_brace: bool,
    phase: IfExprPhase,
    branches: Vec<IfExprBranch>,
    pending_cond: Option<Expr>,
    else_value: Option<Expr>,
    max_child_h: usize,
    failed: bool,
    reported: bool,
}

/// Heap-allocated state for `parse_conditional_use_args`.
struct IfStyleState {
    start: Span,
    end: Span,
    branches: Vec<IfStyleBranch>,
    else_style: Option<(String, Span)>,
    failed: bool,
    reported: bool,
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    lex_diagnostics: Vec<Diagnostic>,
    parse_diagnostics: Vec<Diagnostic>,
    depth: usize,
    max_depth: usize,
    allow_brace_expr: bool,
}

impl Parser {
    fn keyword(&self, offset: usize, word: &str) -> bool {
        matches!(&self.peek(offset).kind, TokenKind::Ident(name) if name == word)
    }

    // Contextual keywords preserve existing identifiers such as a field named `style`.
    fn at_new_declaration(&self) -> bool {
        let offset = usize::from(self.keyword(0, "pub"));
        ((self.keyword(offset, "style") || self.keyword(offset, "record"))
            && matches!(self.peek(offset + 1).kind, TokenKind::Ident(_))
            && self.peek(offset + 2).kind == TokenKind::LBrace)
            || (self.keyword(offset, "theme")
                && matches!(self.peek(offset + 1).kind, TokenKind::Ident(_))
                && self.peek(offset + 2).kind == TokenKind::LBrace
                && matches!(self.peek(offset + 3).kind, TokenKind::Ident(_))
                && self.peek(offset + 4).kind == TokenKind::Colon)
            || (self.keyword(offset, "context")
                && matches!(self.peek(offset + 1).kind, TokenKind::Ident(_))
                && self.peek(offset + 2).kind == TokenKind::Colon)
            || (self.keyword(0, "pub") && self.peek(1).kind == TokenKind::Component)
            || (self.keyword(0, "import")
                && matches!(
                    self.peek(1).kind,
                    TokenKind::StringLit(_) | TokenKind::InvalidImportPath
                ))
    }
    /// Raw index of the next non-`InvalidChar` token at or after `idx`.
    fn next_significant(&self, mut idx: usize) -> usize {
        while let Some(tok) = self.tokens.get(idx) {
            if tok.kind == TokenKind::InvalidChar {
                idx += 1;
            } else {
                break;
            }
        }
        idx
    }

    /// Raw token directly at the cursor without skipping `InvalidChar`.
    /// Used only by the expression parser at primary start and directly after an operand.
    fn raw_current(&self) -> &Token {
        self.tokens
            .get(self.pos)
            .unwrap_or_else(|| self.tokens.last().expect("lexer always emits Eof"))
    }

    /// Consume the raw token at `self.pos` without skipping `InvalidChar`.
    fn bump_raw(&mut self) -> Token {
        let tok = self.raw_current().clone();
        if !matches!(tok.kind, TokenKind::Eof) {
            self.pos += 1;
        }
        tok
    }

    /// Look ahead `offset` significant (non-`InvalidChar`) tokens from the cursor.
    fn peek(&self, offset: usize) -> &Token {
        let mut idx = self.next_significant(self.pos);
        for _ in 0..offset {
            match self.tokens.get(idx) {
                Some(tok) if !matches!(tok.kind, TokenKind::Eof) => {
                    idx = self.next_significant(idx + 1);
                }
                _ => break,
            }
        }
        self.tokens
            .get(idx)
            .unwrap_or_else(|| self.tokens.last().expect("lexer always emits Eof"))
    }

    fn current(&self) -> &Token {
        self.peek(0)
    }

    /// Span of the most recently consumed non-`InvalidChar` token.
    fn prev_span(&self) -> Span {
        let mut idx = self.pos;
        while idx > 0 {
            idx -= 1;
            let tok = &self.tokens[idx];
            if tok.kind != TokenKind::InvalidChar {
                return tok.span;
            }
        }
        self.current().span
    }

    /// Skip any `InvalidChar` trivia and consume the next significant token.
    fn bump(&mut self) -> Token {
        self.pos = self.next_significant(self.pos);
        self.bump_raw()
    }

    fn expect(&mut self, expected: &TokenKind, label: &str) -> Option<Span> {
        if &self.current().kind == expected {
            Some(self.bump().span)
        } else {
            let span = self.current().span;
            self.parse_diagnostics
                .push(Diagnostic::new(format!("expected {label}"), span));
            None
        }
    }

    fn expect_ident(&mut self, label: &str) -> Option<(String, Span)> {
        match &self.current().kind {
            TokenKind::Ident(_) if !self.at_new_declaration() => {
                let tok = self.bump();
                if let TokenKind::Ident(name) = tok.kind {
                    Some((name, tok.span))
                } else {
                    unreachable!()
                }
            }
            _ => {
                let span = self.current().span;
                self.parse_diagnostics
                    .push(Diagnostic::new(format!("expected {label}"), span));
                None
            }
        }
    }

    /// Iteratively skip a balanced delimited sequence (`(...)` or `{...}`) starting at `open`,
    /// tracking both paren and brace nesting so unmatched outer closing delimiters are handed
    /// back to their owner and top-level `component` / `Eof` stops recovery cleanly.
    fn skip_balanced(&mut self, open: TokenKind, close: TokenKind) {
        if self.current().kind != open {
            return;
        }
        let mut stack = vec![close];
        self.bump();
        while !stack.is_empty()
            && !self.at_new_declaration()
            && !matches!(self.current().kind, TokenKind::Eof | TokenKind::Component)
        {
            match self.current().kind {
                TokenKind::LParen => {
                    stack.push(TokenKind::RParen);
                    self.bump();
                }
                TokenKind::LBrace => {
                    stack.push(TokenKind::RBrace);
                    self.bump();
                }
                TokenKind::LBracket => {
                    stack.push(TokenKind::RBracket);
                    self.bump();
                }
                TokenKind::RParen | TokenKind::RBrace | TokenKind::RBracket => {
                    if stack.last() == Some(&self.current().kind) {
                        stack.pop();
                        self.bump();
                    } else if let Some(pos) = stack.iter().rposition(|k| k == &self.current().kind)
                    {
                        stack.truncate(pos);
                        self.bump();
                    } else {
                        break;
                    }
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    /// Iteratively skip an over-deep view node (element, slot, `if`/`else` chain or `for`)
    /// without stealing outer delimiters (`}` or a following `component`).
    fn skip_overdeep_node(&mut self) {
        match self.current().kind {
            TokenKind::If => self.skip_overdeep_if(),
            TokenKind::For => {
                self.bump();
                self.skip_until_block_or_boundary();
                if self.current().kind == TokenKind::LBrace {
                    self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
                }
            }
            TokenKind::Else => {
                self.bump();
                if self.current().kind == TokenKind::If {
                    self.skip_overdeep_if();
                } else if self.current().kind == TokenKind::LBrace {
                    self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
                }
            }
            _ => self.skip_overdeep_element(),
        }
    }

    fn skip_overdeep_if(&mut self) {
        loop {
            self.bump(); // `if`
            self.skip_until_block_or_boundary();
            if self.current().kind == TokenKind::LBrace {
                self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
            }
            if self.current().kind != TokenKind::Else {
                break;
            }
            self.bump(); // `else`
            if self.current().kind == TokenKind::If {
                continue;
            }
            if self.current().kind == TokenKind::LBrace {
                self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
            }
            break;
        }
    }

    fn skip_until_block_or_boundary(&mut self) {
        while !matches!(
            self.current().kind,
            TokenKind::LBrace | TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
        ) && !self.at_new_declaration()
        {
            match self.current().kind {
                TokenKind::LParen => self.skip_balanced(TokenKind::LParen, TokenKind::RParen),
                TokenKind::LBracket => {
                    self.skip_balanced(TokenKind::LBracket, TokenKind::RBracket);
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    /// Iteratively skip an element whose nesting exceeds `max_depth` without stealing outer
    /// delimiters (`}` or a following `component`).
    fn skip_overdeep_element(&mut self) {
        if matches!(self.current().kind, TokenKind::Ident(_)) {
            self.bump();
        }
        if matches!(self.current().kind, TokenKind::LParen) {
            self.skip_balanced(TokenKind::LParen, TokenKind::RParen);
        }
        while self.current().kind == TokenKind::Dot {
            self.bump();
            if self.at_new_declaration() {
                break;
            }
            if matches!(self.current().kind, TokenKind::Ident(_)) {
                self.bump();
            }
            self.skip_balanced(TokenKind::LParen, TokenKind::RParen);
        }
        if matches!(self.current().kind, TokenKind::LBrace) {
            self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
        }
    }

    /// Iteratively skip remaining flat binary operands once expression height exceeds `max_depth`.
    fn skip_flat_expr_tail(&mut self) {
        while matches!(
            self.current().kind,
            TokenKind::Plus
                | TokenKind::Minus
                | TokenKind::Star
                | TokenKind::Slash
                | TokenKind::EqEq
                | TokenKind::BangEq
                | TokenKind::Lt
                | TokenKind::Le
                | TokenKind::Gt
                | TokenKind::Ge
                | TokenKind::AndAnd
                | TokenKind::OrOr
        ) {
            self.bump();
            while matches!(self.current().kind, TokenKind::Minus | TokenKind::Bang) {
                self.bump();
            }
            if self.at_new_declaration() {
                break;
            }
            match self.current().kind {
                TokenKind::LParen => self.skip_balanced(TokenKind::LParen, TokenKind::RParen),
                TokenKind::LBrace if self.allow_brace_expr => {
                    self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
                }
                TokenKind::OrOr if self.peek(1).kind == TokenKind::LBrace => {
                    self.skip_overdeep_action();
                }
                TokenKind::Pipe => self.skip_overdeep_action(),
                TokenKind::LBracket => {
                    self.skip_balanced(TokenKind::LBracket, TokenKind::RBracket);
                }
                TokenKind::If => self.skip_overdeep_if_expr_tokens(),
                TokenKind::Ident(_)
                | TokenKind::StringLit(_)
                | TokenKind::IntLit(_)
                | TokenKind::FloatLit(_)
                | TokenKind::BoolLit(_)
                | TokenKind::None
                | TokenKind::Some
                | TokenKind::InvalidNumber => {
                    self.bump();
                    // A call such as `Name(...)` or `some(...)` is one operand.
                    self.skip_balanced(TokenKind::LParen, TokenKind::RParen);
                }
                _ => break,
            }
            // Postfix steps `.name` and `.name(...)` belong to the operand.
            while self.current().kind == TokenKind::Dot && !self.at_new_declaration() {
                self.bump();
                if matches!(self.current().kind, TokenKind::Ident(_)) && !self.at_new_declaration()
                {
                    self.bump();
                }
                self.skip_balanced(TokenKind::LParen, TokenKind::RParen);
            }
        }
    }

    fn parse_document(&mut self) -> Document {
        let mut document = Document::default();
        while !matches!(self.current().kind, TokenKind::Eof) {
            if matches!(self.current().kind, TokenKind::Component)
                || (self.keyword(0, "pub") && self.peek(1).kind == TokenKind::Component)
            {
                if let Some(comp) = self.parse_component() {
                    document.components.push(comp);
                }
            } else if self.keyword(0, "import") {
                if let Some(import) = self.parse_import() {
                    document.imports.push(import);
                }
            } else if self.keyword(0, "record")
                || (self.keyword(0, "pub") && self.keyword(1, "record"))
            {
                if let Some(record) = self.parse_record() {
                    document.records.push(record);
                }
            } else if self.keyword(0, "context")
                || (self.keyword(0, "pub") && self.keyword(1, "context"))
            {
                if let Some(context) = self.parse_context() {
                    document.contexts.push(context);
                }
            } else if self.keyword(0, "theme")
                || (self.keyword(0, "pub") && self.keyword(1, "theme"))
            {
                if let Some(theme) = self.parse_theme() {
                    document.themes.push(theme);
                }
            } else if self.keyword(0, "style") || self.keyword(0, "pub") {
                if let Some(style) = self.parse_style() {
                    document.styles.push(style);
                }
            } else {
                let tok = self.bump();
                self.parse_diagnostics.push(Diagnostic::new(
                    "expected component, record, context, style, theme or import declaration at top level",
                    tok.span,
                ));
            }
        }
        document
    }

    fn parse_import(&mut self) -> Option<ImportDecl> {
        let start = self.bump().span;
        if self.current().kind == TokenKind::InvalidImportPath {
            self.bump();
            self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
            return None;
        }
        if !matches!(self.current().kind, TokenKind::StringLit(_)) {
            self.parse_diagnostics.push(Diagnostic::new(
                "expected quoted import path",
                self.current().span,
            ));
            return None;
        }
        let TokenKind::StringLit(path) = self.bump().kind else {
            unreachable!("matched quoted path")
        };
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut names = Vec::new();
        loop {
            if self.at_new_declaration() {
                break;
            }
            let Some(name) = self.expect_ident("imported style name") else {
                break;
            };
            names.push(name);
            if self.current().kind != TokenKind::Comma {
                break;
            }
            self.bump();
            if self.current().kind == TokenKind::RBrace {
                break;
            }
        }
        let end = self
            .expect(&TokenKind::RBrace, "'}'")
            .unwrap_or(self.prev_span());
        Some(ImportDecl {
            path: path.value,
            names,
            span: start.merge(end),
        })
    }

    fn parse_style(&mut self) -> Option<StyleDecl> {
        let public = self.keyword(0, "pub");
        let start = self.bump().span;
        if public {
            if !self.keyword(0, "style") {
                self.parse_diagnostics.push(Diagnostic::new(
                    "expected `style`, `theme`, `record`, `context` or `component` after `pub`",
                    self.current().span,
                ));
                return None;
            }
            self.bump();
        }
        let (name, _) = self.expect_ident("style name")?;
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut entries = Vec::new();
        while !matches!(
            self.current().kind,
            TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
        ) && !self.at_new_declaration()
        {
            let Some((key, key_span)) = self.expect_ident("style property") else {
                self.bump();
                continue;
            };
            if self.expect(&TokenKind::Colon, "':'").is_none() {
                continue;
            }
            let args = if self.current().kind == TokenKind::LParen {
                self.style_args()
            } else {
                self.style_value()
                    .map(|(value, _)| value)
                    .into_iter()
                    .collect()
            };
            entries.push(StyleEntry {
                name: key,
                args,
                span: key_span.merge(self.prev_span()),
            });
        }
        let end = self
            .expect(&TokenKind::RBrace, "'}'")
            .unwrap_or(self.prev_span());
        Some(StyleDecl {
            name,
            public,
            entries,
            span: start.merge(end),
        })
    }

    fn parse_theme(&mut self) -> Option<ThemeDecl> {
        let public = self.keyword(0, "pub");
        let start = self.bump().span; // `pub` or `theme`
        if public {
            self.bump(); // `theme`
        }
        let (name, name_span) = self.expect_ident("theme name")?;
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut entries = Vec::new();
        while !matches!(
            self.current().kind,
            TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
        ) && !self.at_new_declaration()
        {
            let Some((key, key_span)) = self.expect_ident("theme token") else {
                self.bump();
                continue;
            };
            if self.expect(&TokenKind::Colon, "':'").is_none() {
                continue;
            }
            if self.current().kind == TokenKind::LParen {
                let span = self.current().span;
                self.parse_diagnostics.push(Diagnostic::new(
                    "expected literal color or number value in theme entry",
                    span,
                ));
                self.skip_balanced(TokenKind::LParen, TokenKind::RParen);
                continue;
            }
            let Some((value, _)) = self.style_value() else {
                continue;
            };
            entries.push(ThemeEntry {
                name: key,
                name_span: key_span,
                value,
                span: key_span.merge(self.prev_span()),
            });
        }
        let end = self
            .expect(&TokenKind::RBrace, "'}'")
            .unwrap_or_else(|| self.prev_span());
        Some(ThemeDecl {
            name,
            name_span,
            public,
            entries,
            span: start.merge(end),
        })
    }

    fn parse_record(&mut self) -> Option<RecordDecl> {
        let public = self.keyword(0, "pub");
        let start = self.bump().span;
        if public {
            self.bump(); // `record`
        }
        let (name, name_span) = self.expect_ident("record name")?;
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut fields = Vec::new();
        while !matches!(
            self.current().kind,
            TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
        ) && !self.at_new_declaration()
        {
            let Some((field_name, field_span)) = self.expect_ident("record field name") else {
                self.bump();
                continue;
            };
            if self.expect(&TokenKind::Colon, "':'").is_none() {
                continue;
            }
            let ty = self.parse_type();
            let mut end = ty.span;
            let default = if self.current().kind == TokenKind::Eq {
                self.bump();
                let expr = self.parse_expr().map(|(expr, _, _)| expr);
                end = self.prev_span();
                expr
            } else {
                None
            };
            fields.push(RecordFieldDecl {
                name: field_name,
                name_span: field_span,
                ty,
                default,
                span: field_span.merge(end),
            });
            if self.current().kind == TokenKind::Comma {
                self.bump();
            }
        }
        let end = self
            .expect(&TokenKind::RBrace, "'}'")
            .unwrap_or(self.prev_span());
        Some(RecordDecl {
            name,
            name_span,
            public,
            fields,
            span: start.merge(end),
        })
    }

    fn parse_context(&mut self) -> Option<ContextDecl> {
        let public = self.keyword(0, "pub");
        let start = self.bump().span; // `pub` or `context`
        if public {
            self.bump(); // `context`
        }
        let Some((name, name_span)) = self.expect_ident("context name") else {
            if self.current().kind == TokenKind::Colon {
                self.bump();
                let _ = self.parse_type();
                if self.current().kind == TokenKind::Eq {
                    self.bump();
                    let _ = self.parse_expr();
                }
            }
            return None;
        };
        if self.expect(&TokenKind::Colon, "':'").is_none() {
            if self.current().kind == TokenKind::Eq {
                self.bump();
                let _ = self.parse_expr();
            }
            return None;
        }
        let ty = self.parse_type();
        let mut end = ty.span;
        let default = if self.current().kind == TokenKind::Eq {
            self.bump();
            let expr = self.parse_expr().map(|(e, _, _)| e);
            end = self.prev_span();
            expr
        } else {
            None
        };
        Some(ContextDecl {
            name,
            name_span,
            public,
            ty,
            default,
            span: start.merge(end),
        })
    }

    /// `type = "action" [ "(" [ type { "," type } [ "," ] ] ")" ] | name [ "<" type ">" ]`.
    /// Each `<` and `(` counts toward the nesting limit like a parenthesis. A type with a syntax
    /// error anywhere inside it is returned as [`TypeExprKind::Error`], after its diagnostic.
    fn parse_type(&mut self) -> TypeExpr {
        let Some((name, name_span)) = self.expect_ident("type name") else {
            let at = self.prev_span().end;
            return TypeExpr {
                kind: TypeExprKind::Error,
                span: Span::new(at, at),
            };
        };
        let mut valid = true;
        if name == "action" {
            let mut end = name_span;
            let mut params = Vec::new();
            if self.current().kind == TokenKind::LParen {
                if !self.enter_type_arguments() {
                    return self.type_error(name_span);
                }
                while !matches!(
                    self.current().kind,
                    TokenKind::RParen
                        | TokenKind::RBrace
                        | TokenKind::Component
                        | TokenKind::Eof
                        | TokenKind::Eq
                ) && !self.at_new_declaration()
                {
                    let param = self.parse_type();
                    valid &= param.kind != TypeExprKind::Error;
                    params.push(param);
                    if self.current().kind == TokenKind::Comma {
                        self.bump();
                    } else {
                        break;
                    }
                }
                let close = self.expect(&TokenKind::RParen, "')'");
                valid &= close.is_some();
                end = close.unwrap_or_else(|| self.prev_span());
                self.depth -= 1;
            }
            if !valid {
                return self.type_error(name_span);
            }
            return TypeExpr {
                kind: TypeExprKind::Action(params),
                span: name_span.merge(end),
            };
        }
        if self.current().kind != TokenKind::Lt {
            return TypeExpr {
                kind: TypeExprKind::Name(name),
                span: name_span,
            };
        }
        if !self.enter_type_arguments() {
            return self.type_error(name_span);
        }
        let mut args = Vec::new();
        loop {
            let arg = self.parse_type();
            valid &= arg.kind != TypeExprKind::Error;
            args.push(arg);
            if self.current().kind == TokenKind::Comma {
                self.bump();
            } else {
                break;
            }
        }
        let close = self.expect_type_close();
        self.depth -= 1;
        match close {
            Some(end) if valid => TypeExpr {
                kind: TypeExprKind::Generic { name, args },
                span: name_span.merge(end),
            },
            _ => self.type_error(name_span),
        }
    }

    /// The malformed type that starts at `start` and ends at the last consumed token.
    fn type_error(&self, start: Span) -> TypeExpr {
        TypeExpr {
            kind: TypeExprKind::Error,
            span: start.merge(self.prev_span()),
        }
    }

    /// Enter the argument list of a type with the cursor on its `<` or `(`. The limit is checked
    /// before the parser descends: at the limit the list is reported and skipped and `false` is
    /// returned, so `parse_type` never recurses past the limit.
    fn enter_type_arguments(&mut self) -> bool {
        if self.depth >= self.max_depth {
            let span = self.current().span;
            self.parse_diagnostics.push(Diagnostic::coded(
                "syntax.depth",
                format!("maximum nesting depth ({}) exceeded", self.max_depth),
                span,
            ));
            self.skip_type_arguments();
            return false;
        }
        self.depth += 1;
        self.bump();
        true
    }

    /// Consume the `>` that closes a type argument list. When it is the first character of a
    /// `>=` token, as in `list<int>= []`, split the token and leave the `=` in place.
    fn expect_type_close(&mut self) -> Option<Span> {
        let idx = self.next_significant(self.pos);
        match self.tokens.get(idx).map(|t| t.kind.clone()) {
            Some(TokenKind::Gt) => Some(self.bump().span),
            Some(TokenKind::Ge) => Some(self.split_greater_equal(idx)),
            _ => {
                let span = self.current().span;
                self.parse_diagnostics
                    .push(Diagnostic::new("expected '>'", span));
                None
            }
        }
    }

    /// Turn the `>=` token at `idx` into the `=` that follows its `>`, and return the span of
    /// the `>`.
    fn split_greater_equal(&mut self, idx: usize) -> Span {
        let span = self.tokens[idx].span;
        self.tokens[idx] = Token {
            kind: TokenKind::Eq,
            span: Span::new(span.start + 1, span.end),
        };
        Span::new(span.start, span.start + 1)
    }

    /// Iteratively skip an over-deep type argument list, with the cursor on its `<` or `(`, up
    /// to and including its closing token. An unclosed list ends before the first token that
    /// cannot belong to a type, such as `=` or the next declaration, so the tokens after the
    /// annotation are kept.
    fn skip_type_arguments(&mut self) {
        let mut nesting = 0usize;
        loop {
            match self.current().kind {
                TokenKind::Lt | TokenKind::LParen => nesting += 1,
                TokenKind::Gt | TokenKind::RParen => {
                    nesting = nesting.saturating_sub(1);
                    if nesting == 0 {
                        self.bump();
                        return;
                    }
                }
                TokenKind::Ge => {
                    // The `>` closes a list and the `=` ends the annotation.
                    let idx = self.next_significant(self.pos);
                    self.split_greater_equal(idx);
                    return;
                }
                TokenKind::Ident(_) if !self.at_new_declaration() => {}
                TokenKind::Comma => {}
                _ => return,
            }
            self.bump();
        }
    }

    fn style_atom(&mut self) -> Option<StyleValue> {
        let negative_span = (self.current().kind == TokenKind::Minus).then(|| self.bump().span);
        let negative = negative_span.is_some();
        if self.keyword(0, "theme") && self.peek(1).kind == TokenKind::Dot {
            let start = self.bump().span; // `theme`
            self.bump(); // '.'
            if let Some(minus_span) = negative_span {
                if matches!(self.current().kind, TokenKind::Ident(_)) && !self.at_new_declaration()
                {
                    self.bump();
                }
                self.parse_diagnostics.push(Diagnostic::new(
                    "expected numeric literal after '-'",
                    minus_span.merge(self.prev_span()),
                ));
                return Some(StyleValue::Error);
            }
            return match self.expect_ident("theme token name") {
                Some((name, name_span)) => Some(StyleValue::Token {
                    name,
                    span: start.merge(name_span),
                }),
                None => Some(StyleValue::Error),
            };
        }
        let sign = if negative { -1.0 } else { 1.0 };
        let value = match &self.current().kind {
            TokenKind::IntLit(v) => StyleValue::Number(*v as f64 * sign),
            TokenKind::FloatLit(v) => StyleValue::Number(*v * sign),
            TokenKind::InvalidNumber => StyleValue::Error,
            TokenKind::ColorLit(v) if !negative => StyleValue::Color(*v),
            TokenKind::BoolLit(v) if !negative => StyleValue::Bool(*v),
            TokenKind::Ident(v) if !negative && !self.at_new_declaration() => {
                StyleValue::Name(v.clone())
            }
            _ => {
                self.parse_diagnostics.push(Diagnostic::new(
                    "expected literal style value or style name",
                    self.current().span,
                ));
                return None;
            }
        };
        self.bump();
        Some(value)
    }

    /// An atom, or a call of atoms such as `linear(90, #000, #fff)`. The flag says that a call
    /// was left without its `)`, which is already reported.
    fn style_value(&mut self) -> Option<(StyleValue, bool)> {
        if self.current().kind == TokenKind::Minus
            && matches!(self.peek(1).kind, TokenKind::Ident(_))
            && self.peek(2).kind == TokenKind::LParen
        {
            let start = self.bump().span; // '-'
            self.bump(); // name
            self.parse_diagnostics.push(Diagnostic::new(
                "expected numeric literal after '-'",
                start.merge(self.prev_span()),
            ));
            self.bump(); // '('
            return Some((StyleValue::Error, !self.skip_style_call(false)));
        }
        let name_span = self.current().span;
        match self.style_atom()? {
            StyleValue::Name(name) if self.current().kind == TokenKind::LParen => {
                Some(self.style_call(name, name_span))
            }
            value => Some((value, false)),
        }
    }

    #[inline(never)]
    fn style_call(&mut self, name: String, name_span: Span) -> (StyleValue, bool) {
        self.bump(); // '('
        let mut args = Vec::new();
        let mut failed = false;
        while self.current().kind != TokenKind::RParen {
            if self.ends_style_call() {
                self.expect(&TokenKind::RParen, "')'");
                return (StyleValue::Error, true);
            }
            if self.current().kind == TokenKind::Comma {
                self.parse_diagnostics.push(Diagnostic::new(
                    "expected literal style value or style name",
                    self.current().span,
                ));
                return (StyleValue::Error, !self.skip_style_call(false));
            }
            let minus = usize::from(self.current().kind == TokenKind::Minus);
            if matches!(self.peek(minus).kind, TokenKind::Ident(_))
                && self.peek(minus + 1).kind == TokenKind::LParen
            {
                for _ in 0..=minus {
                    self.bump();
                }
                self.parse_diagnostics.push(Diagnostic::new(
                    "a call in a style value cannot contain another call",
                    self.current().span,
                ));
                return (StyleValue::Error, !self.skip_style_call(false));
            }
            let Some(arg) = self.style_atom() else {
                return (StyleValue::Error, !self.skip_style_call(true));
            };
            failed |= arg == StyleValue::Error;
            args.push(arg);
            match self.current().kind {
                TokenKind::Comma => {
                    self.bump();
                }
                TokenKind::RParen => {}
                _ => {
                    self.expect(&TokenKind::RParen, "')'");
                    return (StyleValue::Error, !self.skip_style_call(true));
                }
            }
        }
        let close = self.bump().span; // ')'
        let value = if failed {
            StyleValue::Error
        } else {
            StyleValue::Call {
                name,
                name_span,
                args,
                span: name_span.merge(close),
            }
        };
        (value, false)
    }

    /// Whether the current token cannot belong to the arguments of a style call.
    fn ends_style_call(&self) -> bool {
        match self.current().kind {
            TokenKind::Eof
            | TokenKind::Component
            | TokenKind::LBrace
            | TokenKind::RBrace
            | TokenKind::Dot => true,
            TokenKind::Ident(_) if self.peek(1).kind == TokenKind::Colon => true,
            _ => self.at_new_declaration(),
        }
    }

    /// Skip the rest of a faulty style call, through its `)`. Returns `false` when there is none
    /// before the next entry, modifier or declaration. `missing` says that the `)` or a comma
    /// may be missing, so that what looks like a following element is kept too.
    #[inline(never)]
    fn skip_style_call(&mut self, missing: bool) -> bool {
        let mut depth = 0_usize;
        loop {
            match self.current().kind {
                TokenKind::LParen => depth += 1,
                TokenKind::RParen => {
                    self.bump();
                    if depth == 0 {
                        return true;
                    }
                    depth -= 1;
                    continue;
                }
                // `theme.TOKEN` has no `(` after the name, a modifier has one.
                TokenKind::Dot => {
                    if self.peek(2).kind == TokenKind::LParen {
                        return false;
                    }
                }
                TokenKind::Ident(_)
                    if missing && depth == 0 && self.peek(1).kind == TokenKind::LParen =>
                {
                    return false;
                }
                _ if self.ends_style_call() => return false,
                _ => {}
            }
            self.bump();
        }
    }

    fn style_args(&mut self) -> Vec<StyleValue> {
        self.bump(); // '('
        let mut args = Vec::new();
        while self.current().kind != TokenKind::RParen {
            let Some((arg, unclosed)) = self.style_value() else {
                break;
            };
            args.push(arg);
            if unclosed {
                // One mistake: the list's own `)` is not reported as well.
                if self.current().kind == TokenKind::RParen {
                    self.bump();
                }
                return args;
            }
            if self.current().kind != TokenKind::Comma {
                break;
            }
            self.bump();
        }
        self.expect(&TokenKind::RParen, "')'");
        args
    }

    #[inline(never)]
    fn parse_modifiers(&mut self) -> Vec<StyleEntry> {
        let mut modifiers = Vec::new();
        while self.current().kind == TokenKind::Dot {
            let start = self.bump().span;
            let Some((name, _)) = self.expect_ident("modifier name") else {
                break;
            };
            if self.current().kind != TokenKind::LParen {
                self.expect(&TokenKind::LParen, "'('");
                break;
            }
            let args = if name == "use" && self.peek(1).kind == TokenKind::If {
                self.parse_conditional_use_args()
            } else {
                self.style_args()
            };
            modifiers.push(StyleEntry {
                name,
                args,
                span: start.merge(self.prev_span()),
            });
        }
        modifiers
    }

    #[inline(never)]
    fn parse_conditional_use_args(&mut self) -> Vec<StyleValue> {
        self.bump(); // '('
        let start = self.current().span;
        if self.depth >= self.max_depth {
            self.skip_overdeep_if_expr(start);
            if self.current().kind == TokenKind::Comma {
                self.bump();
            }
            if self.current().kind == TokenKind::RParen {
                self.bump();
            } else if !matches!(self.current().kind, TokenKind::LBrace | TokenKind::Dot) {
                self.skip_to_matching_close(TokenKind::RParen);
            }
            return vec![StyleValue::Error];
        }
        self.depth += 1;
        let prev_allow_brace = self.allow_brace_expr;
        let mut state = Box::new(IfStyleState {
            start,
            end: start,
            branches: Vec::new(),
            else_style: None,
            failed: false,
            reported: false,
        });

        loop {
            let should_parse_cond =
                self.prepare_if_condition(&mut state.reported, &mut state.failed, &mut state.end);
            let cond = if should_parse_cond {
                let parsed = self.parse_expr();
                self.allow_brace_expr = prev_allow_brace;
                match parsed {
                    Some((expr, _, span)) => {
                        state.end = state.end.merge(span);
                        (!state.failed).then_some(expr)
                    }
                    None => {
                        state.failed = true;
                        state.reported = true;
                        state.end = state.end.merge(self.prev_span());
                        None
                    }
                }
            } else {
                None
            };

            let style_name = self.parse_if_style_block(&mut state, true);
            if !state.failed {
                if let (Some(condition), Some((style, style_span))) = (cond, style_name) {
                    state.branches.push(IfStyleBranch {
                        condition,
                        style,
                        style_span,
                    });
                } else {
                    state.failed = true;
                }
            }

            if self.current().kind != TokenKind::Else {
                break;
            }
            let else_kw = self.bump().span; // `else`
            state.end = state.end.merge(else_kw);
            if self.current().kind == TokenKind::If {
                continue;
            }
            let else_name = self.parse_if_style_block(&mut state, false);
            if !state.failed {
                if let Some(pair) = else_name {
                    state.else_style = Some(pair);
                } else {
                    state.failed = true;
                }
            }
            if self.current().kind == TokenKind::Else {
                if !state.reported {
                    self.parse_diagnostics.push(Diagnostic::new(
                        "unexpected `else` after the final `else` block",
                        self.current().span,
                    ));
                    state.reported = true;
                }
                state.failed = true;
                let skip_end = self.skip_extra_else_branches();
                state.end = state.end.merge(skip_end);
            }
            break;
        }

        self.allow_brace_expr = prev_allow_brace;
        self.depth -= 1;

        let saw_comma = if self.current().kind == TokenKind::Comma {
            self.bump();
            true
        } else {
            false
        };
        if self.current().kind == TokenKind::RParen {
            self.bump();
        } else {
            if !state.reported {
                self.parse_diagnostics
                    .push(Diagnostic::new("expected ')'", self.current().span));
                state.reported = true;
            }
            state.failed = true;
            if saw_comma || !matches!(self.current().kind, TokenKind::LBrace | TokenKind::Dot) {
                self.skip_to_matching_close(TokenKind::RParen);
            }
        }

        if state.failed {
            vec![StyleValue::Error]
        } else {
            let span = state.start.merge(state.end);
            vec![StyleValue::If(Box::new(IfStyle {
                branches: state.branches,
                else_style: state.else_style,
                span,
            }))]
        }
    }

    #[inline(never)]
    fn parse_if_style_block(
        &mut self,
        state: &mut IfStyleState,
        is_if_branch: bool,
    ) -> Option<(String, Span)> {
        if self.current().kind != TokenKind::LBrace {
            if !state.reported {
                let message = if is_if_branch {
                    "expected '{'"
                } else {
                    "expected `if` or '{' after `else`"
                };
                self.parse_diagnostics
                    .push(Diagnostic::new(message, self.current().span));
                state.reported = true;
            }
            state.failed = true;
            self.skip_missing_if_expr_block(true);
            state.end = state.end.merge(self.prev_span());
            return None;
        }
        let open_span = self.bump().span; // '{'
        state.end = state.end.merge(open_span);
        if self.current().kind == TokenKind::RBrace {
            if !state.reported {
                self.parse_diagnostics
                    .push(Diagnostic::new("expected style name", self.current().span));
                state.reported = true;
            }
            state.failed = true;
            let close_span = self.bump().span;
            state.end = state.end.merge(close_span);
            return None;
        }
        let ident =
            if matches!(self.current().kind, TokenKind::Ident(_)) && !self.at_new_declaration() {
                let tok = self.bump();
                let TokenKind::Ident(name) = tok.kind else {
                    unreachable!()
                };
                Some((name, tok.span))
            } else {
                None
            };
        match ident {
            Some((name, name_span)) if self.current().kind == TokenKind::RBrace => {
                let close_span = self.bump().span;
                state.end = state.end.merge(close_span);
                Some((name, name_span))
            }
            Some(_) => {
                if !state.reported {
                    self.parse_diagnostics
                        .push(Diagnostic::new("expected '}'", self.current().span));
                    state.reported = true;
                }
                state.failed = true;
                let close_span = self.skip_to_matching_rbrace();
                state.end = state.end.merge(close_span);
                None
            }
            None => {
                if !state.reported {
                    self.parse_diagnostics
                        .push(Diagnostic::new("expected style name", self.current().span));
                    state.reported = true;
                }
                state.failed = true;
                let close_span = self.skip_to_matching_rbrace();
                state.end = state.end.merge(close_span);
                None
            }
        }
    }

    fn parse_component(&mut self) -> Option<ComponentDecl> {
        let public = self.keyword(0, "pub");
        let start = self.bump().span; // `pub` or `component`
        if public {
            self.bump(); // `component`
        }
        let (name, name_span) = self.expect_ident("component name")?;
        self.expect(&TokenKind::LBrace, "'{'")?;

        let mut fields = Vec::new();
        let mut provides = Vec::new();
        let mut themes = Vec::new();
        let mut hooks = Vec::new();
        let mut view_state = ViewBlockState::Missing;
        let mut view = Vec::new();

        while !matches!(
            self.current().kind,
            TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
        ) && !self.at_new_declaration()
        {
            match self.current().kind {
                TokenKind::Prop => {
                    if let Some(f) = self.parse_field(FieldKind::Prop) {
                        fields.push(f);
                    }
                }
                TokenKind::State => {
                    if let Some(f) = self.parse_field(FieldKind::State) {
                        fields.push(f);
                    }
                }
                TokenKind::Derived => {
                    if let Some(f) = self.parse_field(FieldKind::Derived) {
                        fields.push(f);
                    }
                }
                TokenKind::View => {
                    let (nodes, complete) = self.parse_view_block();
                    view.extend(nodes);
                    if complete {
                        if view_state == ViewBlockState::Missing {
                            view_state = ViewBlockState::Present;
                        }
                    } else {
                        view_state = ViewBlockState::Malformed;
                    }
                }
                _ if self.keyword(0, "provide") => {
                    if let Some(provide) = self.parse_provide() {
                        provides.push(provide);
                    }
                }
                _ if self.keyword(0, "inject") => {
                    if let Some(f) = self.parse_inject() {
                        fields.push(f);
                    }
                }
                _ if self.keyword(0, "on_mount") => {
                    if let Some(hook) = self.parse_hook(HookKind::Mount) {
                        hooks.push(hook);
                    }
                }
                _ if self.keyword(0, "on_unmount") => {
                    if let Some(hook) = self.parse_hook(HookKind::Unmount) {
                        hooks.push(hook);
                    }
                }
                _ if self.keyword(0, "theme") && self.peek(1).kind == TokenKind::Eq => {
                    if let Some(theme) = self.parse_theme_member() {
                        themes.push(theme);
                    }
                }
                _ => {
                    let tok = self.bump();
                    self.parse_diagnostics.push(Diagnostic::new(
                        "unexpected token inside component body",
                        tok.span,
                    ));
                }
            }
        }

        let end = self
            .expect(&TokenKind::RBrace, "'}'")
            .unwrap_or_else(|| self.prev_span());

        Some(ComponentDecl {
            name,
            name_span,
            public,
            fields,
            provides,
            themes,
            hooks,
            view_state,
            view,
            span: start.merge(end),
        })
    }

    fn parse_theme_member(&mut self) -> Option<ThemeMemberDecl> {
        let start = self.bump().span; // `theme`
        self.bump(); // '='
        let (value, _, _) = self.parse_expr()?;
        let end = self.prev_span();
        Some(ThemeMemberDecl {
            value,
            span: start.merge(end),
        })
    }

    fn parse_hook(&mut self, kind: HookKind) -> Option<HookDecl> {
        let keyword_span = self.bump().span; // `on_mount` or `on_unmount`
        if !matches!(
            self.current().kind,
            TokenKind::LBrace | TokenKind::Pipe | TokenKind::OrOr
        ) {
            self.parse_diagnostics.push(Diagnostic::new(
                "expected '{' or action parameter list after lifecycle hook",
                self.current().span,
            ));
            return None;
        }
        let (expr, _, block_span) = self.parse_action_block()?;
        match expr.kind {
            ExprKind::ActionBlock(block) => Some(HookDecl {
                kind,
                keyword_span,
                block: *block,
                block_span,
                span: keyword_span.merge(block_span),
            }),
            _ => None,
        }
    }

    fn parse_provide(&mut self) -> Option<ProvideDecl> {
        let start = self.bump().span; // `provide`
        let Some((name, name_span)) = self.expect_ident("context name") else {
            if self.current().kind == TokenKind::Eq {
                self.bump();
                let _ = self.parse_expr();
            }
            return None;
        };
        self.expect(&TokenKind::Eq, "'='")?;
        let (value, _, _) = self.parse_expr()?;
        let end = self.prev_span();
        Some(ProvideDecl {
            name,
            name_span,
            value,
            span: start.merge(end),
        })
    }

    fn parse_inject(&mut self) -> Option<FieldDecl> {
        let start = self.bump().span; // `inject`
        let (name, name_span) = self.expect_ident("context name")?;
        Some(FieldDecl {
            kind: FieldKind::Inject,
            name,
            name_span,
            ty: None,
            init: None,
            span: start.merge(name_span),
        })
    }

    fn parse_field(&mut self, kind: FieldKind) -> Option<FieldDecl> {
        let start = self.bump().span;
        let (name, name_span) = self.expect_ident("field name")?;
        let mut end = name_span;

        let ty = if matches!(self.current().kind, TokenKind::Colon) {
            self.bump();
            let ty = self.parse_type();
            end = ty.span;
            Some(ty)
        } else {
            None
        };

        let init = if matches!(self.current().kind, TokenKind::Eq) {
            self.bump();
            let expr = self.parse_expr().map(|(e, _, _)| e);
            end = self.prev_span();
            expr
        } else {
            None
        };

        Some(FieldDecl {
            kind,
            name,
            name_span,
            ty,
            init,
            span: start.merge(end),
        })
    }

    fn parse_view_block(&mut self) -> (Vec<Node>, bool) {
        let view_kw_span = self.bump().span; // `view`
        let parse_diag_before = self.parse_diagnostics.len();
        if self.expect(&TokenKind::LBrace, "'{'").is_none() {
            return (Vec::new(), false);
        }
        let mut nodes = Vec::new();
        while !matches!(
            self.current().kind,
            TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
        ) && !self.at_new_declaration()
        {
            let before = self.pos;
            if let Some(node) = self.parse_node() {
                nodes.push(node);
            } else if self.pos == before
                && !self.at_new_declaration()
                && !matches!(
                    self.current().kind,
                    TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
                )
            {
                self.bump();
            }
        }
        let rbrace_span = self.expect(&TokenKind::RBrace, "'}'");
        let had_parse_diag = self.parse_diagnostics.len() > parse_diag_before;
        let had_lex_diag_in_block = match rbrace_span {
            Some(rbrace) => {
                let first_in_range = self
                    .lex_diagnostics
                    .partition_point(|d| d.span.start < view_kw_span.end);
                self.lex_diagnostics
                    .get(first_in_range)
                    .is_some_and(|d| d.span.start < rbrace.start)
            }
            None => true,
        };
        (nodes, !had_parse_diag && !had_lex_diag_in_block)
    }

    fn parse_node(&mut self) -> Option<Node> {
        if self.depth >= self.max_depth {
            let span = self.current().span;
            self.parse_diagnostics.push(Diagnostic::coded(
                "syntax.depth",
                format!("maximum nesting depth ({}) exceeded", self.max_depth),
                span,
            ));
            self.skip_overdeep_node();
            return None;
        }
        match self.current().kind {
            TokenKind::If => self.parse_if_node().map(Node::If),
            TokenKind::For => self.parse_for_node().map(Node::For),
            TokenKind::Else => {
                self.recover_dangling_else();
                None
            }
            _ if self.keyword(0, "slot") && !self.at_new_declaration() => {
                self.parse_slot_node().map(Node::Slot)
            }
            _ => self.parse_element().map(Node::Element),
        }
    }

    /// Parse `{ { node } }` with the cursor on `{`; the caller owns the nesting depth increment.
    fn parse_node_block(&mut self) -> (Vec<Node>, Option<Span>) {
        self.bump(); // '{'
        let mut children = Vec::new();
        while !matches!(
            self.current().kind,
            TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
        ) && !self.at_new_declaration()
        {
            let before_pos = self.pos;
            if let Some(child) = self.parse_node() {
                children.push(child);
            } else if self.pos == before_pos
                && !self.at_new_declaration()
                && !matches!(
                    self.current().kind,
                    TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
                )
            {
                self.bump();
            }
        }
        let rbrace = self.expect(&TokenKind::RBrace, "'}'");
        (children, rbrace)
    }

    /// Parse an expression in a control-flow header (`if` condition, `for` list or `for` key),
    /// where a top-level `{` begins the body block rather than an action block.
    fn parse_header_expr(&mut self) -> Option<Expr> {
        let prev = self.allow_brace_expr;
        self.allow_brace_expr = false;
        let expr = self.parse_expr().map(|(e, _, _)| e);
        self.allow_brace_expr = prev;
        expr
    }

    fn parse_if_node(&mut self) -> Option<IfNode> {
        let start = self.bump().span; // `if`
        self.depth += 1;
        let (pattern, condition, mut end, children) = self.parse_if_branch_tail();
        let mut branches = vec![IfBranch {
            pattern,
            condition,
            children,
            span: start.merge(end),
        }];
        let mut else_children = None;
        let mut else_span = None;

        while self.current().kind == TokenKind::Else {
            let else_kw = self.bump().span; // `else`
            match self.current().kind {
                TokenKind::If => {
                    let branch_start = self.bump().span; // `if`
                    let (pattern, condition, branch_end, children) = self.parse_if_branch_tail();
                    end = branch_end;
                    branches.push(IfBranch {
                        pattern,
                        condition,
                        children,
                        span: branch_start.merge(branch_end),
                    });
                }
                TokenKind::LBrace => {
                    let (children, rbrace) = self.parse_node_block();
                    let branch_end = rbrace.unwrap_or_else(|| self.prev_span());
                    end = branch_end;
                    else_children = Some(children);
                    else_span = Some(else_kw.merge(branch_end));
                    break;
                }
                _ => {
                    self.parse_diagnostics.push(Diagnostic::new(
                        "expected `if` or '{' after `else`",
                        self.current().span,
                    ));
                    end = else_kw;
                    break;
                }
            }
        }

        self.depth -= 1;
        Some(IfNode {
            branches,
            else_children,
            else_span,
            span: start.merge(end),
        })
    }

    fn at_some_pattern(&self) -> bool {
        self.peek(0).kind == TokenKind::Some
            && self.peek(1).kind == TokenKind::LParen
            && matches!(self.peek(2).kind, TokenKind::Ident(_))
            && self.peek(3).kind == TokenKind::RParen
            && self.peek(4).kind == TokenKind::Eq
    }

    fn at_reserved_some_pattern(&self) -> bool {
        self.peek(0).kind == TokenKind::Some
            && self.peek(1).kind == TokenKind::LParen
            && is_reserved_word(&self.peek(2).kind)
            && self.peek(3).kind == TokenKind::RParen
            && self.peek(4).kind == TokenKind::Eq
    }

    fn parse_if_branch_tail(&mut self) -> (Option<(String, Span)>, Expr, Span, Vec<Node>) {
        let mut bad_pattern = false;
        let pattern = if self.at_some_pattern() {
            self.bump(); // `some`
            self.bump(); // '('
            let ident_tok = self.bump();
            let TokenKind::Ident(name) = ident_tok.kind else {
                unreachable!("at_some_pattern checked for an identifier");
            };
            self.bump(); // ')'
            self.bump(); // '='
            Some((name, ident_tok.span))
        } else if self.at_reserved_some_pattern() {
            bad_pattern = true;
            self.bump(); // `some`
            self.bump(); // '('
            let _ = self.expect_ident("pattern name");
            self.bump(); // reserved word
            self.bump(); // ')'
            self.bump(); // '='
            None
        } else {
            None
        };
        let parsed_cond = self.parse_header_expr();
        let has_cond = parsed_cond.is_some();
        let condition = if bad_pattern {
            let span = parsed_cond
                .map(|e| e.span)
                .unwrap_or_else(|| self.prev_span());
            Expr::new(ExprKind::Error, span)
        } else {
            parsed_cond.unwrap_or_else(|| {
                let at = self.current().span.start;
                Expr::new(ExprKind::Error, Span::new(at, at))
            })
        };
        let (children, end) = if self.current().kind == TokenKind::LBrace {
            let (children, rbrace) = self.parse_node_block();
            (children, rbrace.unwrap_or_else(|| self.prev_span()))
        } else {
            if has_cond {
                self.expect(&TokenKind::LBrace, "'{'");
            }
            (Vec::new(), self.prev_span())
        };
        (pattern, condition, end, children)
    }

    fn recover_dangling_else(&mut self) {
        let else_span = self.bump().span;
        self.parse_diagnostics.push(Diagnostic::new(
            "unexpected `else` without matching `if`",
            else_span,
        ));
        match self.current().kind {
            TokenKind::If => {
                let _ = self.parse_if_node();
            }
            TokenKind::LBrace => {
                self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
            }
            _ => {}
        }
    }

    fn parse_for_node(&mut self) -> Option<ForNode> {
        let start = self.bump().span; // `for`
        self.depth += 1;

        let item = if matches!(
            self.current().kind,
            TokenKind::In | TokenKind::Comma | TokenKind::LBrace
        ) {
            let span = self.current().span;
            self.parse_diagnostics
                .push(Diagnostic::new("expected loop item name", span));
            None
        } else {
            let parsed = self.expect_ident("loop item name");
            if parsed.is_none()
                && !self.at_new_declaration()
                && !matches!(
                    self.current().kind,
                    TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
                )
                && matches!(self.peek(1).kind, TokenKind::In | TokenKind::Comma)
            {
                self.bump();
            }
            parsed
        };

        let mut index = None;
        let mut saw_comma = false;
        if self.current().kind == TokenKind::Comma {
            saw_comma = true;
            self.bump(); // ','
            if matches!(self.current().kind, TokenKind::In | TokenKind::LBrace) {
                let span = self.current().span;
                self.parse_diagnostics
                    .push(Diagnostic::new("expected loop index name", span));
            } else {
                index = self.expect_ident("loop index name");
                if index.is_none()
                    && !self.at_new_declaration()
                    && !matches!(
                        self.current().kind,
                        TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
                    )
                    && self.peek(1).kind == TokenKind::In
                {
                    self.bump();
                }
            }
        }

        let has_in = if self.current().kind == TokenKind::In {
            self.bump();
            true
        } else if item.is_some() && !(saw_comma && index.is_none()) {
            self.expect(&TokenKind::In, "'in'");
            false
        } else {
            false
        };

        let parsed_list = if self.current().kind == TokenKind::LBrace
            || matches!(
                self.current().kind,
                TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
            )
            || self.at_new_declaration()
        {
            if has_in {
                let span = self.current().span;
                self.parse_diagnostics
                    .push(Diagnostic::new("expected expression", span));
            }
            None
        } else {
            self.parse_header_expr()
        };
        let has_list = parsed_list.is_some();
        let list = parsed_list.unwrap_or_else(|| {
            let at = self.current().span.start;
            Expr::new(ExprKind::Error, Span::new(at, at))
        });

        let mut key = None;
        let mut key_missing_expr = false;
        if self.keyword(0, "key") && !self.at_new_declaration() {
            self.bump(); // `key`
            match self.parse_header_expr() {
                Some(expr) => key = Some(expr),
                None => {
                    key_missing_expr = true;
                    let at = self.current().span.start;
                    key = Some(Expr::new(ExprKind::Error, Span::new(at, at)));
                }
            }
        }

        let (children, end) = if self.current().kind == TokenKind::LBrace {
            let (children, rbrace) = self.parse_node_block();
            (children, rbrace.unwrap_or_else(|| self.prev_span()))
        } else {
            if has_list && !key_missing_expr {
                self.expect(&TokenKind::LBrace, "'{'");
            }
            (Vec::new(), self.prev_span())
        };

        self.depth -= 1;

        let (item, item_span) = item?;
        Some(ForNode {
            item,
            item_span,
            index,
            list,
            key,
            children,
            span: start.merge(end),
        })
    }

    fn parse_slot_node(&mut self) -> Option<SlotNode> {
        let start = self.bump().span; // `slot`
        self.depth += 1;
        let result = match self.current().kind {
            TokenKind::LBrace => {
                let lbrace_span = self.current().span;
                self.parse_diagnostics.push(Diagnostic::new(
                    "expected '(' before '{' in slot node; default content needs no `slot` wrapper",
                    lbrace_span,
                ));
                self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
                None
            }
            TokenKind::LParen => {
                self.bump(); // '('
                let name = self.expect_ident("slot name");
                let rparen = if name.is_some() {
                    self.expect(&TokenKind::RParen, "')'")
                } else {
                    None
                };
                match (name, rparen) {
                    (Some((name, name_span)), Some(mut end)) => {
                        if self.current().kind == TokenKind::LBrace {
                            self.bump(); // '{'
                            let mut children = Vec::new();
                            while !matches!(
                                self.current().kind,
                                TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
                            ) && !self.at_new_declaration()
                            {
                                let before_pos = self.pos;
                                if let Some(child) = self.parse_node() {
                                    children.push(child);
                                } else if self.pos == before_pos
                                    && !self.at_new_declaration()
                                    && !matches!(
                                        self.current().kind,
                                        TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
                                    )
                                {
                                    self.bump();
                                }
                            }
                            if let Some(rbrace) = self.expect(&TokenKind::RBrace, "'}'") {
                                end = rbrace;
                            }
                            Some(SlotNode {
                                kind: SlotNodeKind::Provider {
                                    name,
                                    name_span,
                                    children,
                                },
                                span: start.merge(end),
                            })
                        } else {
                            Some(SlotNode {
                                kind: SlotNodeKind::Outlet {
                                    name: Some((name, name_span)),
                                },
                                span: start.merge(end),
                            })
                        }
                    }
                    _ => {
                        while !matches!(
                            self.current().kind,
                            TokenKind::RParen
                                | TokenKind::RBrace
                                | TokenKind::Component
                                | TokenKind::Eof
                        ) && !self.at_new_declaration()
                        {
                            self.bump();
                        }
                        if self.current().kind == TokenKind::RParen {
                            self.bump();
                        }
                        if self.current().kind == TokenKind::LBrace {
                            self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
                        }
                        None
                    }
                }
            }
            _ => Some(SlotNode {
                kind: SlotNodeKind::Outlet { name: None },
                span: start,
            }),
        };
        self.depth -= 1;
        result
    }

    fn parse_element(&mut self) -> Option<ElementNode> {
        let (tag, start) = self.expect_ident("element name")?;
        self.depth += 1;
        let mut end = start;
        let mut positional_args = Vec::new();
        let mut named_args = Vec::new();
        let mut children = Vec::new();

        if matches!(self.current().kind, TokenKind::LParen) {
            self.bump();
            while !matches!(
                self.current().kind,
                TokenKind::RParen | TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
            ) && !self.at_new_declaration()
            {
                let before_pos = self.pos;
                let is_named = matches!(self.peek(0).kind, TokenKind::Ident(_))
                    && matches!(self.peek(1).kind, TokenKind::Colon);
                let is_reserved_named = is_reserved_word(&self.peek(0).kind)
                    && matches!(self.peek(1).kind, TokenKind::Colon);
                if is_named {
                    if let Some((arg_name, arg_start)) = self.expect_ident("argument name") {
                        self.bump(); // ':'
                        if let Some((value, _, _)) = self.parse_expr() {
                            let arg_end = self.prev_span();
                            named_args.push(NamedArg {
                                name: arg_name,
                                value,
                                span: arg_start.merge(arg_end),
                            });
                        }
                    }
                } else if is_reserved_named {
                    let _ = self.expect_ident("argument name");
                    self.bump(); // reserved word
                    self.bump(); // ':'
                    let _ = self.parse_expr();
                } else if let Some((expr, _, _)) = self.parse_expr() {
                    positional_args.push(expr);
                }

                if matches!(self.current().kind, TokenKind::Comma) {
                    self.bump();
                } else if matches!(
                    self.current().kind,
                    TokenKind::RParen | TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
                ) {
                    break;
                } else if self.pos == before_pos {
                    self.bump();
                } else {
                    break;
                }
            }
            if let Some(rparen) = self.expect(&TokenKind::RParen, "')'") {
                end = rparen;
            }
        }

        let modifiers = self.parse_modifiers();
        if let Some(last) = modifiers.last() {
            end = last.span;
        }
        if matches!(self.current().kind, TokenKind::LBrace) {
            self.bump();
            while !matches!(
                self.current().kind,
                TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
            ) && !self.at_new_declaration()
            {
                let before_pos = self.pos;
                if let Some(child) = self.parse_node() {
                    children.push(child);
                } else if self.pos == before_pos
                    && !self.at_new_declaration()
                    && !matches!(
                        self.current().kind,
                        TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
                    )
                {
                    self.bump();
                }
            }
            if let Some(rbrace) = self.expect(&TokenKind::RBrace, "'}'") {
                end = rbrace;
            }
        }

        self.depth -= 1;

        Some(ElementNode {
            tag,
            tag_span: start,
            positional_args,
            named_args,
            modifiers,
            children,
            span: start.merge(end),
        })
    }

    fn can_start_recovery_operand(&self) -> bool {
        match &self.raw_current().kind {
            TokenKind::Ident(_) => {
                !self.at_new_declaration()
                    && !matches!(self.peek(1).kind, TokenKind::Eq | TokenKind::Colon)
            }
            TokenKind::None => self.peek(1).kind != TokenKind::Colon,
            TokenKind::Some => self.peek(1).kind == TokenKind::LParen,
            TokenKind::StringLit(_)
            | TokenKind::IntLit(_)
            | TokenKind::FloatLit(_)
            | TokenKind::BoolLit(_)
            | TokenKind::InvalidNumber
            | TokenKind::LParen
            | TokenKind::LBracket => true,
            _ => false,
        }
    }

    fn parse_expr(&mut self) -> Option<(Expr, usize, Span)> {
        let (mut expr, mut height, mut outer_span) = self.parse_binary(PREC_OR)?;
        if self.raw_current().kind == TokenKind::InvalidChar {
            let start = outer_span;
            let mut end = start;
            while self.raw_current().kind == TokenKind::InvalidChar {
                end = self.skip_recovery_noise();
                if self.can_start_recovery_operand() {
                    if let Some((_, _, rhs_outer)) = self.parse_binary(PREC_OR) {
                        end = rhs_outer;
                    }
                }
            }
            let span = start.merge(end);
            expr = Expr::new(ExprKind::Error, span);
            height = 1;
            outer_span = span;
        }
        Some((expr, height, outer_span))
    }

    /// Consume the invalid characters, `=` and prefix operators that error recovery treats as a
    /// single invalid operator, and return the span of the last token consumed. The prefix
    /// operators are skipped here, iteratively, so that recovery never recurses on them.
    fn skip_recovery_noise(&mut self) -> Span {
        let mut end = self.raw_current().span;
        while matches!(
            self.raw_current().kind,
            TokenKind::InvalidChar | TokenKind::Eq | TokenKind::Minus | TokenKind::Bang
        ) {
            end = self.bump_raw().span;
        }
        end
    }

    /// Report an expression that grew taller than the limit and skip the rest of its flat tail.
    fn report_expr_too_tall(&mut self, op_span: Span) {
        self.parse_diagnostics.push(Diagnostic::coded(
            "syntax.depth",
            format!("expression depth exceeds maximum ({})", self.max_depth),
            op_span,
        ));
        self.skip_flat_expr_tail();
    }

    fn compare_op(&self) -> Option<CompareOp> {
        match self.raw_current().kind {
            TokenKind::EqEq => Some(CompareOp::Eq),
            TokenKind::BangEq => Some(CompareOp::Ne),
            TokenKind::Lt => Some(CompareOp::Lt),
            TokenKind::Le => Some(CompareOp::Le),
            TokenKind::Gt => Some(CompareOp::Gt),
            TokenKind::Ge => Some(CompareOp::Ge),
            _ => None,
        }
    }

    /// Binary operator at the cursor with its precedence (higher binds tighter).
    fn binary_op(&self) -> Option<(u8, BinaryKind)> {
        Some(match self.raw_current().kind {
            TokenKind::OrOr => (PREC_OR, BinaryKind::Logic(LogicOp::Or)),
            TokenKind::AndAnd => (PREC_AND, BinaryKind::Logic(LogicOp::And)),
            TokenKind::Plus => (PREC_ADD, BinaryKind::Arith(BinOp::Add)),
            TokenKind::Minus => (PREC_ADD, BinaryKind::Arith(BinOp::Sub)),
            TokenKind::Star => (PREC_MUL, BinaryKind::Arith(BinOp::Mul)),
            TokenKind::Slash => (PREC_MUL, BinaryKind::Arith(BinOp::Div)),
            _ => (PREC_COMPARE, BinaryKind::Compare(self.compare_op()?)),
        })
    }

    /// Report the second comparison operator of a chain, consume the rest of the chain and
    /// return its full span; the caller turns the chain into one error node so that no type
    /// diagnostic follows. Kept out of `parse_binary` to keep that recursive frame small.
    #[inline(never)]
    fn consume_comparison_chain(&mut self, mut span: Span) -> Span {
        self.parse_diagnostics.push(Diagnostic::new(
            "comparison operators cannot be chained; add parentheses",
            self.raw_current().span,
        ));
        while self.compare_op().is_some() {
            self.bump_raw();
            match self.parse_binary(PREC_COMPARE + 1) {
                Some((_, _, tail_outer)) => span = span.merge(tail_outer),
                None => break,
            }
        }
        span
    }

    /// Precedence climbing over every binary level in one function, so a nested group costs the
    /// same few native stack frames as before the operator levels were added. Operators of equal
    /// precedence are left-associative; comparisons do not chain.
    fn parse_binary(&mut self, min_prec: u8) -> Option<(Expr, usize, Span)> {
        let (mut lhs, mut lhs_h, mut lhs_outer) = self.parse_unary()?;
        while let Some((prec, kind)) = self.binary_op() {
            if prec < min_prec {
                break;
            }
            let op_span = self.raw_current().span;
            if lhs_h >= self.max_depth {
                self.report_expr_too_tall(op_span);
                break;
            }
            self.bump_raw();
            let (rhs, rhs_h, rhs_outer) = self.parse_binary(prec + 1)?;
            let next_h = lhs_h.max(rhs_h) + 1;
            if next_h > self.max_depth {
                self.report_expr_too_tall(op_span);
                break;
            }
            let span = lhs_outer.merge(rhs_outer);
            if matches!(kind, BinaryKind::Compare(_)) && self.compare_op().is_some() {
                let span = self.consume_comparison_chain(span);
                lhs = Expr::new(ExprKind::Error, span);
                lhs_outer = span;
                lhs_h = 1;
                continue;
            }
            let kind = binary_expr_kind(kind, lhs, rhs);
            lhs = Expr::new(kind, span);
            lhs_outer = span;
            lhs_h = next_h;
        }
        Some((lhs, lhs_h, lhs_outer))
    }

    /// Parse a run of prefix operators and their operand. The run is read iteratively and the
    /// nested nodes are built only when the chain fits the height limit, so neither parsing nor
    /// dropping a long prefix chain recurses beyond the clamped limit. Everything that does not
    /// need to stay live across the recursive operand parse lives in helpers, so a nested group
    /// costs few native stack bytes.
    fn parse_unary(&mut self) -> Option<(Expr, usize, Span)> {
        let prefixes = self.read_prefixes();
        let mut operand = self.parse_primary()?;
        if self.raw_current().kind == TokenKind::Dot {
            operand = self.parse_postfix(operand);
        }
        Some(self.finish_unary(prefixes, operand))
    }

    #[inline(never)]
    fn read_prefixes(&mut self) -> Vec<(UnaryOp, Span)> {
        let mut prefixes: Vec<(UnaryOp, Span)> = Vec::new();
        loop {
            let op = match self.raw_current().kind {
                TokenKind::Minus => UnaryOp::Neg,
                TokenKind::Bang => UnaryOp::Not,
                _ => break,
            };
            prefixes.push((op, self.bump_raw().span));
        }
        prefixes
    }

    /// Apply the postfix steps and then the prefix operators to a parsed primary.
    #[inline(never)]
    fn finish_unary(
        &mut self,
        prefixes: Vec<(UnaryOp, Span)>,
        operand: (Expr, usize, Span),
    ) -> (Expr, usize, Span) {
        let (expr, operand_h, outer) = operand;
        if prefixes.is_empty() {
            return (expr, operand_h, outer);
        }
        // Applying prefixes from the innermost out, the first one that pushes the height past
        // the limit is the one reported.
        let fits = self.max_depth.saturating_sub(operand_h);
        if prefixes.len() > fits {
            let offender = prefixes[prefixes.len() - fits - 1].1;
            let first = prefixes[0].1;
            self.parse_diagnostics.push(Diagnostic::coded(
                "syntax.depth",
                format!("expression depth exceeds maximum ({})", self.max_depth),
                offender,
            ));
            let span = first.merge(outer);
            return (Expr::new(ExprKind::Error, span), 1, span);
        }
        let height = operand_h + prefixes.len();
        let (expr, outer) = wrap_prefixes(expr, outer, prefixes);
        (expr, height, outer)
    }

    /// Error recovery for an invalid character at the start of an operand. Kept out of
    /// `parse_primary` so the recursive path through nested groups keeps a small native frame.
    #[inline(never)]
    fn parse_recovery_operand(&mut self) -> Option<(Expr, usize, Span)> {
        let start = self.raw_current().span;
        let mut end = self.skip_recovery_noise();
        if self.can_start_recovery_operand() {
            if let Some((_, _, rhs_outer)) = self.parse_primary() {
                end = rhs_outer;
            }
        }
        let span = start.merge(end);
        Some((Expr::new(ExprKind::Error, span), 1, span))
    }

    /// A parenthesized expression; the only operand form that nests besides action blocks.
    #[inline(never)]
    fn parse_paren_expr(&mut self) -> Option<(Expr, usize, Span)> {
        let open_span = self.current().span;
        if self.depth >= self.max_depth {
            self.parse_diagnostics.push(Diagnostic::coded(
                "syntax.depth",
                format!("maximum nesting depth ({}) exceeded", self.max_depth),
                open_span,
            ));
            self.skip_balanced(TokenKind::LParen, TokenKind::RParen);
            return None;
        }
        self.depth += 1;
        let prev_allow_brace = self.allow_brace_expr;
        self.allow_brace_expr = true;
        self.bump();
        let inner = self.parse_expr();
        let close_span = self
            .expect(&TokenKind::RParen, "')'")
            .unwrap_or_else(|| self.prev_span());
        self.allow_brace_expr = prev_allow_brace;
        self.depth -= 1;
        inner.map(|(expr, h, _)| (expr, h, open_span.merge(close_span)))
    }

    /// Operands that cannot nest: names, literals and the "expected expression" error.
    #[inline(never)]
    fn parse_atom(&mut self) -> Option<(Expr, usize, Span)> {
        match &self.current().kind {
            TokenKind::Ident(_) if !self.at_new_declaration() => {
                let tok = self.bump();
                let TokenKind::Ident(s) = tok.kind else {
                    unreachable!()
                };
                Some((Expr::new(ExprKind::Ident(s), tok.span), 1, tok.span))
            }
            TokenKind::StringLit(_) => {
                let tok = self.bump();
                if let TokenKind::StringLit(s) = tok.kind {
                    Some((Expr::new(ExprKind::String(s), tok.span), 1, tok.span))
                } else {
                    unreachable!()
                }
            }
            TokenKind::IntLit(_) => {
                let tok = self.bump();
                if let TokenKind::IntLit(v) = tok.kind {
                    Some((Expr::new(ExprKind::Int(v), tok.span), 1, tok.span))
                } else {
                    unreachable!()
                }
            }
            TokenKind::FloatLit(_) => {
                let tok = self.bump();
                if let TokenKind::FloatLit(v) = tok.kind {
                    Some((Expr::new(ExprKind::Float(v), tok.span), 1, tok.span))
                } else {
                    unreachable!()
                }
            }
            TokenKind::BoolLit(_) => {
                let tok = self.bump();
                if let TokenKind::BoolLit(v) = tok.kind {
                    Some((Expr::new(ExprKind::Bool(v), tok.span), 1, tok.span))
                } else {
                    unreachable!()
                }
            }
            TokenKind::None => {
                let span = self.bump().span;
                Some((Expr::new(ExprKind::None, span), 1, span))
            }
            TokenKind::InvalidNumber => {
                let span = self.bump().span;
                Some((Expr::new(ExprKind::Error, span), 1, span))
            }
            _ => {
                let span = self.current().span;
                self.parse_diagnostics
                    .push(Diagnostic::new("expected expression", span));
                None
            }
        }
    }

    fn parse_primary(&mut self) -> Option<(Expr, usize, Span)> {
        if self.raw_current().kind == TokenKind::InvalidChar {
            return self.parse_recovery_operand();
        }
        match &self.current().kind {
            TokenKind::LParen => self.parse_paren_expr(),
            TokenKind::LBrace if self.allow_brace_expr => self.parse_action_block(),
            TokenKind::Pipe | TokenKind::OrOr => self.parse_action_block(),
            TokenKind::LBracket => self.parse_list_literal(),
            TokenKind::Some => self.parse_some_expr(),
            TokenKind::If => self.parse_if_expr(),
            TokenKind::Ident(_)
                if !self.at_new_declaration() && self.peek(1).kind == TokenKind::LParen =>
            {
                self.parse_named_call()
            }
            _ => self.parse_atom(),
        }
    }

    /// `if_expr = "if" expression "{" expression "}" { "else" "if" expression "{" expression "}" } "else" "{" expression "}"`.
    /// Branches are read iteratively and chain state lives on the heap, so `parse_if_expr` is the
    /// only small frame on the recursive expression path.
    #[inline(never)]
    fn parse_if_expr(&mut self) -> Option<(Expr, usize, Span)> {
        let mut state = self.start_if_expr()?;
        while let Some(slot) = self.next_if_expr_slot(&mut state) {
            let parsed = self.parse_expr();
            self.record_if_expr_slot(&mut state, slot, parsed);
        }
        Some(self.finish_if_expr(state))
    }

    #[inline(never)]
    fn start_if_expr(&mut self) -> Option<Box<IfExprState>> {
        let start = self.current().span;
        if self.depth >= self.max_depth {
            self.skip_overdeep_if_expr(start);
            return None;
        }
        if !self.allow_brace_expr {
            self.parse_diagnostics.push(Diagnostic::new(
                "conditional expression in a header must be parenthesized",
                start,
            ));
        }
        self.depth += 1;
        Some(Box::new(IfExprState {
            start,
            end: start,
            prev_allow_brace: self.allow_brace_expr,
            phase: IfExprPhase::StartBranch,
            branches: Vec::new(),
            pending_cond: None,
            else_value: None,
            max_child_h: 0,
            failed: false,
            reported: false,
        }))
    }

    /// Consume `if` and prepare for parsing a conditional branch's header condition.
    /// Returns `true` when the caller should parse a condition expression with
    /// `allow_brace_expr = false`; returns `false` when the condition is immediately `{`.
    #[inline(never)]
    fn prepare_if_condition(
        &mut self,
        reported: &mut bool,
        failed: &mut bool,
        end: &mut Span,
    ) -> bool {
        self.bump(); // `if`
        if self.at_some_pattern() || self.at_reserved_some_pattern() {
            self.bump(); // `some`
            self.bump(); // '('
            self.bump(); // name
            self.bump(); // ')'
            let eq_span = self.bump().span; // '='
            *end = end.merge(eq_span);
            if !*reported {
                self.parse_diagnostics.push(Diagnostic::new(
                    "pattern branches are only allowed in view `if` nodes",
                    eq_span,
                ));
                *reported = true;
            }
            *failed = true;
            if self.current().kind == TokenKind::LBrace {
                return false;
            }
            self.allow_brace_expr = false;
            return true;
        }
        if self.current().kind == TokenKind::LBrace {
            if !*reported {
                self.parse_diagnostics
                    .push(Diagnostic::new("expected expression", self.current().span));
                *reported = true;
            }
            *failed = true;
            *end = end.merge(self.prev_span());
            return false;
        }
        self.allow_brace_expr = false;
        true
    }

    #[inline(never)]
    fn next_if_expr_slot(&mut self, state: &mut IfExprState) -> Option<IfExprSlot> {
        loop {
            match state.phase {
                IfExprPhase::StartBranch => {
                    state.phase = IfExprPhase::BranchBlock;
                    if self.prepare_if_condition(
                        &mut state.reported,
                        &mut state.failed,
                        &mut state.end,
                    ) {
                        return Some(IfExprSlot::Cond);
                    }
                    continue;
                }
                IfExprPhase::BranchBlock => {
                    state.phase = IfExprPhase::AfterBranch;
                    if let Some(slot) = self.open_if_expr_block(state, true) {
                        return Some(slot);
                    }
                }
                IfExprPhase::AfterBranch => {
                    if self.current().kind != TokenKind::Else {
                        if !state.reported {
                            self.parse_diagnostics
                                .push(Diagnostic::new("expected `else`", self.current().span));
                            state.reported = true;
                        }
                        state.failed = true;
                        state.phase = IfExprPhase::Done;
                        return None;
                    }
                    let else_kw = self.bump().span; // `else`
                    state.end = state.end.merge(else_kw);
                    if self.current().kind == TokenKind::If {
                        state.phase = IfExprPhase::StartBranch;
                        continue;
                    }
                    state.phase = IfExprPhase::AfterElse;
                    if let Some(slot) = self.open_if_expr_block(state, false) {
                        return Some(slot);
                    }
                }
                IfExprPhase::AfterElse => {
                    if self.current().kind == TokenKind::Else {
                        if !state.reported {
                            self.parse_diagnostics.push(Diagnostic::new(
                                "unexpected `else` after the final `else` block",
                                self.current().span,
                            ));
                            state.reported = true;
                        }
                        state.failed = true;
                        let skip_end = self.skip_extra_else_branches();
                        state.end = state.end.merge(skip_end);
                    }
                    state.phase = IfExprPhase::Done;
                    return None;
                }
                IfExprPhase::Done => return None,
            }
        }
    }

    #[inline(never)]
    fn open_if_expr_block(
        &mut self,
        state: &mut IfExprState,
        is_if_branch: bool,
    ) -> Option<IfExprSlot> {
        if self.current().kind != TokenKind::LBrace {
            if !state.reported {
                let message = if is_if_branch {
                    "expected '{'"
                } else {
                    "expected `if` or '{' after `else`"
                };
                self.parse_diagnostics
                    .push(Diagnostic::new(message, self.current().span));
                state.reported = true;
            }
            state.failed = true;
            state.pending_cond = None;
            self.skip_missing_if_expr_block(is_if_branch);
            state.end = state.end.merge(self.prev_span());
            return None;
        }
        let open_span = self.bump().span; // '{'
        state.end = state.end.merge(open_span);
        if self.current().kind == TokenKind::RBrace {
            if !state.reported {
                self.parse_diagnostics
                    .push(Diagnostic::new("expected expression", self.current().span));
                state.reported = true;
            }
            state.failed = true;
            state.pending_cond = None;
            let close_span = self.bump().span;
            state.end = state.end.merge(close_span);
            return None;
        }
        self.allow_brace_expr = true;
        Some(if is_if_branch {
            IfExprSlot::BranchValue
        } else {
            IfExprSlot::ElseValue
        })
    }

    #[inline(never)]
    fn record_if_expr_slot(
        &mut self,
        state: &mut IfExprState,
        slot: IfExprSlot,
        parsed: Option<(Expr, usize, Span)>,
    ) {
        self.allow_brace_expr = state.prev_allow_brace;
        match slot {
            IfExprSlot::Cond => {
                if state.failed {
                    if let Some((_, _, span)) = parsed {
                        state.end = state.end.merge(span);
                    }
                    return;
                }
                match parsed {
                    Some((expr, height, span)) => {
                        state.max_child_h = state.max_child_h.max(height);
                        state.end = state.end.merge(span);
                        state.pending_cond = Some(expr);
                    }
                    None => {
                        state.failed = true;
                        state.reported = true;
                        state.end = state.end.merge(self.prev_span());
                    }
                }
            }
            IfExprSlot::BranchValue | IfExprSlot::ElseValue => match parsed {
                Some((expr, height, _)) if self.current().kind == TokenKind::RBrace => {
                    let close_span = self.bump().span;
                    state.end = state.end.merge(close_span);
                    state.max_child_h = state.max_child_h.max(height);
                    if !state.failed {
                        if matches!(slot, IfExprSlot::BranchValue) {
                            if let Some(condition) = state.pending_cond.take() {
                                state.branches.push(IfExprBranch {
                                    condition,
                                    value: expr,
                                });
                            } else {
                                state.failed = true;
                            }
                        } else {
                            state.else_value = Some(expr);
                        }
                    } else {
                        state.pending_cond = None;
                    }
                }
                Some(_) => {
                    if !state.reported {
                        self.parse_diagnostics
                            .push(Diagnostic::new("expected '}'", self.current().span));
                        state.reported = true;
                    }
                    state.failed = true;
                    state.pending_cond = None;
                    let close_span = self.skip_to_matching_rbrace();
                    state.end = state.end.merge(close_span);
                }
                None => {
                    state.failed = true;
                    state.reported = true;
                    state.pending_cond = None;
                    let close_span = if self.current().kind == TokenKind::RBrace {
                        self.bump().span
                    } else {
                        self.skip_to_matching_rbrace()
                    };
                    state.end = state.end.merge(close_span);
                }
            },
        }
    }

    #[inline(never)]
    fn finish_if_expr(&mut self, state: Box<IfExprState>) -> (Expr, usize, Span) {
        self.allow_brace_expr = state.prev_allow_brace;
        self.depth -= 1;
        let span = state.start.merge(state.end);
        if state.failed {
            return (Expr::new(ExprKind::Error, span), 1, span);
        }
        let Some(else_value) = state.else_value else {
            return (Expr::new(ExprKind::Error, span), 1, span);
        };
        let height = state.max_child_h + 1;
        if height > self.max_depth {
            self.parse_diagnostics.push(Diagnostic::coded(
                "syntax.depth",
                format!("expression depth exceeds maximum ({})", self.max_depth),
                span,
            ));
            return (Expr::new(ExprKind::Error, span), 1, span);
        }
        let node = Box::new(IfExpr {
            branches: state.branches,
            else_value,
        });
        (Expr::new(ExprKind::If(node), span), height, span)
    }

    #[inline(never)]
    fn skip_overdeep_if_expr(&mut self, start: Span) {
        self.parse_diagnostics.push(Diagnostic::coded(
            "syntax.depth",
            format!("maximum nesting depth ({}) exceeded", self.max_depth),
            start,
        ));
        self.skip_overdeep_if_expr_tokens();
    }

    #[inline(never)]
    fn skip_overdeep_if_expr_tokens(&mut self) {
        loop {
            if self.current().kind != TokenKind::If {
                break;
            }
            self.bump(); // `if`
            self.skip_until_if_expr_block_or_boundary();
            if self.current().kind == TokenKind::LBrace {
                self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
            }
            if self.current().kind != TokenKind::Else {
                break;
            }
            self.bump(); // `else`
            if self.current().kind == TokenKind::If {
                continue;
            }
            if self.current().kind == TokenKind::LBrace {
                self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
            }
            break;
        }
    }

    fn skip_until_if_expr_block_or_boundary(&mut self) {
        while !matches!(
            self.current().kind,
            TokenKind::LBrace
                | TokenKind::RBrace
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::Component
                | TokenKind::Prop
                | TokenKind::State
                | TokenKind::Derived
                | TokenKind::View
                | TokenKind::Eof
        ) && !self.at_new_declaration()
        {
            match self.current().kind {
                TokenKind::LParen => self.skip_balanced(TokenKind::LParen, TokenKind::RParen),
                TokenKind::LBracket => {
                    self.skip_balanced(TokenKind::LBracket, TokenKind::RBracket);
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    fn at_component_member_boundary(&self) -> bool {
        matches!(
            self.current().kind,
            TokenKind::Prop | TokenKind::State | TokenKind::Derived | TokenKind::View
        ) || (self.keyword(0, "provide")
            && matches!(self.peek(1).kind, TokenKind::Ident(_))
            && self.peek(2).kind == TokenKind::Eq)
            || (self.keyword(0, "inject") && matches!(self.peek(1).kind, TokenKind::Ident(_)))
            || ((self.keyword(0, "on_mount") || self.keyword(0, "on_unmount"))
                && matches!(
                    self.peek(1).kind,
                    TokenKind::LBrace | TokenKind::Pipe | TokenKind::OrOr
                ))
            || (self.keyword(0, "theme") && self.peek(1).kind == TokenKind::Eq)
    }

    /// Skip every `else { ... }` and `else if cond { ... }` after a conditional's final `else`.
    #[inline(never)]
    fn skip_extra_else_branches(&mut self) -> Span {
        while self.current().kind == TokenKind::Else {
            self.bump(); // `else`
            if self.current().kind == TokenKind::If {
                self.bump();
            }
            self.skip_missing_if_expr_block(true);
        }
        self.prev_span()
    }

    #[inline(never)]
    fn skip_missing_if_expr_block(&mut self, stop_at_else: bool) {
        while !matches!(
            self.current().kind,
            TokenKind::LBrace
                | TokenKind::RBrace
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::Comma
                | TokenKind::Component
                | TokenKind::Eof
        ) && !(stop_at_else && self.current().kind == TokenKind::Else)
            && !self.at_new_declaration()
            && !self.at_component_member_boundary()
            && !(matches!(self.current().kind, TokenKind::Ident(_))
                && self.peek(1).kind == TokenKind::Eq)
        {
            match self.current().kind {
                TokenKind::LParen => self.skip_balanced(TokenKind::LParen, TokenKind::RParen),
                TokenKind::LBracket => {
                    self.skip_balanced(TokenKind::LBracket, TokenKind::RBracket);
                }
                _ => {
                    self.bump();
                }
            }
        }
        // After a final `else`, a `{` in a header may open the node's body, so it is left alone there.
        if (stop_at_else || self.allow_brace_expr) && self.current().kind == TokenKind::LBrace {
            self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
        }
    }

    #[inline(never)]
    fn skip_to_matching_rbrace(&mut self) -> Span {
        self.skip_to_matching_close(TokenKind::RBrace)
    }

    #[inline(never)]
    fn skip_to_matching_close(&mut self, close: TokenKind) -> Span {
        let mut stack = vec![close];
        while !stack.is_empty()
            && !self.at_new_declaration()
            && !matches!(
                self.current().kind,
                TokenKind::Eof
                    | TokenKind::Component
                    | TokenKind::Prop
                    | TokenKind::State
                    | TokenKind::Derived
                    | TokenKind::View
            )
        {
            match self.current().kind {
                TokenKind::LParen => {
                    stack.push(TokenKind::RParen);
                    self.bump();
                }
                TokenKind::LBrace => {
                    stack.push(TokenKind::RBrace);
                    self.bump();
                }
                TokenKind::LBracket => {
                    stack.push(TokenKind::RBracket);
                    self.bump();
                }
                TokenKind::RParen | TokenKind::RBrace | TokenKind::RBracket => {
                    if stack.last() == Some(&self.current().kind) {
                        stack.pop();
                        self.bump();
                    } else if let Some(pos) = stack.iter().rposition(|k| k == &self.current().kind)
                    {
                        stack.truncate(pos);
                        self.bump();
                    } else {
                        break;
                    }
                }
                _ => {
                    self.bump();
                }
            }
        }
        self.prev_span()
    }

    /// `some(args)`. Kept small because it sits on the recursive path through nested argument lists.
    #[inline(never)]
    fn parse_some_expr(&mut self) -> Option<(Expr, usize, Span)> {
        let tok = self.bump();
        if self.current().kind != TokenKind::LParen {
            self.expect(&TokenKind::LParen, "'('");
            return Some((Expr::new(ExprKind::Error, tok.span), 1, tok.span));
        }
        let parsed = self.parse_call_args();
        Some(self.finish_some(tok, parsed))
    }

    #[inline(never)]
    fn finish_some(
        &mut self,
        tok: Token,
        parsed: Option<(Vec<CallArg>, usize, Span)>,
    ) -> (Expr, usize, Span) {
        let Some((args, height, close)) = parsed else {
            let span = tok.span.merge(self.prev_span());
            return (Expr::new(ExprKind::Error, span), 1, span);
        };
        let span = tok.span.merge(close);
        if height + 1 > self.max_depth {
            self.parse_diagnostics.push(Diagnostic::coded(
                "syntax.depth",
                format!("expression depth exceeds maximum ({})", self.max_depth),
                span,
            ));
            return (Expr::new(ExprKind::Error, span), 1, span);
        }
        (Expr::new(ExprKind::Some(args), span), height + 1, span)
    }

    /// `name call_args`, a record construction. Kept small because it sits on the recursive path
    /// through nested argument lists.
    #[inline(never)]
    fn parse_named_call(&mut self) -> Option<(Expr, usize, Span)> {
        let tok = self.bump();
        let parsed = self.parse_call_args();
        Some(self.finish_call(tok, parsed))
    }

    #[inline(never)]
    fn finish_call(
        &mut self,
        tok: Token,
        parsed: Option<(Vec<CallArg>, usize, Span)>,
    ) -> (Expr, usize, Span) {
        let TokenKind::Ident(name) = tok.kind else {
            unreachable!("caller checked for an identifier")
        };
        let Some((args, height, close)) = parsed else {
            let span = tok.span.merge(self.prev_span());
            return (Expr::new(ExprKind::Error, span), 1, span);
        };
        let span = tok.span.merge(close);
        if height + 1 > self.max_depth {
            self.parse_diagnostics.push(Diagnostic::coded(
                "syntax.depth",
                format!("expression depth exceeds maximum ({})", self.max_depth),
                span,
            ));
            return (Expr::new(ExprKind::Error, span), 1, span);
        }
        let call = Box::new(CallExpr {
            name,
            name_span: tok.span,
            args,
        });
        (Expr::new(ExprKind::Call(call), span), height + 1, span)
    }

    /// `list = "[" [ expression { "," expression } [ "," ] ] "]"`. Elements are read in a loop,
    /// so a long literal costs no native stack; only its nesting is limited.
    #[inline(never)]
    fn parse_list_literal(&mut self) -> Option<(Expr, usize, Span)> {
        let open_span = self.current().span;
        if self.depth >= self.max_depth {
            self.skip_overdeep_group(open_span, TokenKind::LBracket, TokenKind::RBracket);
            return None;
        }
        self.depth += 1;
        let prev_allow_brace = self.allow_brace_expr;
        self.allow_brace_expr = true;
        self.bump(); // '['
        let mut items = Vec::new();
        let mut max_child_h = 0usize;
        while !self.at_list_end() {
            let before_pos = self.pos;
            if let Some((item, height, _)) = self.parse_expr() {
                max_child_h = max_child_h.max(height);
                items.push(item);
            }
            if self.current().kind == TokenKind::Comma {
                self.bump();
            } else if self.at_list_end() || self.pos != before_pos {
                break;
            } else {
                self.bump();
            }
        }
        self.allow_brace_expr = prev_allow_brace;
        self.finish_list(open_span, items, max_child_h)
    }

    /// Whether the cursor is at a token that ends a list literal's element loop.
    fn at_list_end(&self) -> bool {
        matches!(
            self.current().kind,
            TokenKind::RBracket
                | TokenKind::RBrace
                | TokenKind::RParen
                | TokenKind::Component
                | TokenKind::Eof
        ) || self.at_new_declaration()
    }

    #[inline(never)]
    fn finish_list(
        &mut self,
        open_span: Span,
        items: Vec<Expr>,
        max_child_h: usize,
    ) -> Option<(Expr, usize, Span)> {
        let close_span = self
            .expect(&TokenKind::RBracket, "']'")
            .unwrap_or_else(|| self.prev_span());
        self.depth -= 1;
        let span = open_span.merge(close_span);
        if max_child_h + 1 > self.max_depth {
            self.parse_diagnostics.push(Diagnostic::coded(
                "syntax.depth",
                format!("expression depth exceeds maximum ({})", self.max_depth),
                span,
            ));
            return Some((Expr::new(ExprKind::Error, span), 1, span));
        }
        Some((
            Expr::new(ExprKind::List(items), span),
            max_child_h + 1,
            span,
        ))
    }

    /// Report an over-deep group and skip it iteratively without stealing outer delimiters.
    #[inline(never)]
    fn skip_overdeep_group(&mut self, open_span: Span, open: TokenKind, close: TokenKind) {
        self.parse_diagnostics.push(Diagnostic::coded(
            "syntax.depth",
            format!("maximum nesting depth ({}) exceeded", self.max_depth),
            open_span,
        ));
        self.skip_balanced(open, close);
    }

    /// `call_args = "(" [ call_arg { "," call_arg } [ "," ] ] ")"` with the cursor on `(`.
    /// Returns the arguments, the greatest argument height and the closing span, or `None` when
    /// the nesting limit skipped the whole list.
    #[inline(never)]
    fn parse_call_args(&mut self) -> Option<(Vec<CallArg>, usize, Span)> {
        let open_span = self.current().span;
        if self.depth >= self.max_depth {
            self.skip_overdeep_group(open_span, TokenKind::LParen, TokenKind::RParen);
            return None;
        }
        self.depth += 1;
        let prev_allow_brace = self.allow_brace_expr;
        self.allow_brace_expr = true;
        self.bump(); // '('
        let mut args = Vec::new();
        let mut max_arg_h = 0usize;
        while !self.at_args_end() {
            let before_pos = self.pos;
            if let Some(arg) = self.parse_call_arg(&mut max_arg_h) {
                args.push(arg);
            }
            if self.current().kind == TokenKind::Comma {
                self.bump();
            } else if self.at_args_end() {
                break;
            } else if self.pos == before_pos {
                self.bump();
            } else {
                break;
            }
        }
        self.allow_brace_expr = prev_allow_brace;
        let close = self.close_args();
        Some((args, max_arg_h, close))
    }

    /// Whether the cursor is at a token that ends an argument list's loop.
    fn at_args_end(&self) -> bool {
        matches!(
            self.current().kind,
            TokenKind::RParen | TokenKind::RBrace | TokenKind::Component | TokenKind::Eof
        ) || self.at_new_declaration()
    }

    #[inline(never)]
    fn close_args(&mut self) -> Span {
        let close = self
            .expect(&TokenKind::RParen, "')'")
            .unwrap_or_else(|| self.prev_span());
        self.depth -= 1;
        close
    }

    /// `call_arg = [ name ":" ] expression`, raising `max_height` to the value's height.
    #[inline(never)]
    fn parse_call_arg(&mut self, max_height: &mut usize) -> Option<CallArg> {
        if is_reserved_word(&self.peek(0).kind) && self.peek(1).kind == TokenKind::Colon {
            let _ = self.expect_ident("argument name");
            self.bump(); // reserved word
            self.bump(); // ':'
            let _ = self.parse_expr();
            return None;
        }
        let name = self.parse_arg_label();
        let (value, height, _) = self.parse_expr()?;
        *max_height = (*max_height).max(height);
        Some(Self::make_call_arg(name, value))
    }

    #[inline(never)]
    fn parse_arg_label(&mut self) -> Option<(String, Span)> {
        let named = matches!(self.peek(0).kind, TokenKind::Ident(_))
            && matches!(self.peek(1).kind, TokenKind::Colon);
        if !named {
            return None;
        }
        let label = self.expect_ident("argument name")?;
        self.bump(); // ':'
        Some(label)
    }

    #[inline(never)]
    fn make_call_arg(name: Option<(String, Span)>, value: Expr) -> CallArg {
        let span = name
            .as_ref()
            .map_or(value.span, |(_, s)| *s)
            .merge(value.span);
        CallArg { name, value, span }
    }

    /// `postfix = primary { "." name [ call_args ] }`. Each step adds one level to the height.
    /// The steps are read iteratively and the nested nodes are built only when the chain fits
    /// the height limit, so neither parsing nor dropping a long chain recurses past the limit.
    #[inline(never)]
    fn parse_postfix(&mut self, operand: (Expr, usize, Span)) -> (Expr, usize, Span) {
        let (expr, height, outer) = operand;
        let mut steps: Vec<PostfixStep> = Vec::new();
        let mut state = PostfixState {
            height,
            offender: None,
        };
        while self.raw_current().kind == TokenKind::Dot {
            if !self.parse_postfix_step(&mut steps, &mut state) {
                break;
            }
        }
        self.build_postfix(expr, outer, steps, state)
    }

    /// Read one `.name` or `.name(...)` step. Returns `false` when the name is missing.
    #[inline(never)]
    fn parse_postfix_step(
        &mut self,
        steps: &mut Vec<PostfixStep>,
        state: &mut PostfixState,
    ) -> bool {
        self.bump_raw(); // '.'
        let Some((name, name_span)) = self.expect_ident("field or method name") else {
            return false;
        };
        let mut step = PostfixStep {
            name,
            name_span,
            args: None,
            end: name_span,
        };
        let mut arg_h = 0;
        if self.raw_current().kind == TokenKind::LParen {
            match self.parse_call_args() {
                Some((args, args_h, close)) => {
                    step.args = Some(args);
                    arg_h = args_h;
                    step.end = close;
                }
                None => {
                    step.args = Some(Vec::new());
                    step.end = name_span.merge(self.prev_span());
                }
            }
        }
        state.height = state.height.max(arg_h) + 1;
        if state.height > self.max_depth && state.offender.is_none() {
            state.offender = Some(name_span);
        }
        steps.push(step);
        true
    }

    #[inline(never)]
    fn build_postfix(
        &mut self,
        expr: Expr,
        outer: Span,
        steps: Vec<PostfixStep>,
        state: PostfixState,
    ) -> (Expr, usize, Span) {
        if let Some(offender) = state.offender {
            self.parse_diagnostics.push(Diagnostic::coded(
                "syntax.depth",
                format!("expression depth exceeds maximum ({})", self.max_depth),
                offender,
            ));
            let end = steps.last().map_or(outer, |s| s.end);
            let span = outer.merge(end);
            return (Expr::new(ExprKind::Error, span), 1, span);
        }
        let mut expr = expr;
        let mut span = outer;
        for step in steps {
            span = span.merge(step.end);
            expr = match step.args {
                Some(args) => Expr::new(
                    ExprKind::MethodCall(Box::new(MethodCallExpr {
                        target: expr,
                        name: step.name,
                        name_span: step.name_span,
                        args,
                    })),
                    span,
                ),
                None => Expr::new(
                    ExprKind::Field {
                        target: Box::new(expr),
                        name: step.name,
                        name_span: step.name_span,
                    },
                    span,
                ),
            };
        }
        (expr, state.height, span)
    }

    /// Whether the cursor is at a token that ends an action parameter list loop.
    fn at_param_list_end(&self) -> bool {
        matches!(
            self.current().kind,
            TokenKind::Pipe
                | TokenKind::LBrace
                | TokenKind::RBrace
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::Prop
                | TokenKind::State
                | TokenKind::Derived
                | TokenKind::View
                | TokenKind::Component
                | TokenKind::Eof
        ) || self.at_new_declaration()
    }

    /// Iteratively skip an over-deep action block (including any leading `|...|` or `||` header)
    /// without stealing outer delimiters.
    #[inline(never)]
    fn skip_overdeep_action(&mut self) {
        match self.current().kind {
            TokenKind::OrOr => {
                self.bump();
            }
            TokenKind::Pipe => {
                self.bump();
                while !self.at_param_list_end() {
                    self.bump();
                }
                if self.current().kind == TokenKind::Pipe {
                    self.bump();
                }
            }
            _ => {}
        }
        if self.current().kind == TokenKind::LBrace {
            self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
        }
    }

    /// Parse `"|" [ name { "," name } [ "," ] ] "|"` with the cursor on the opening `|`.
    /// Returns the parsed parameters, the span of the list, and whether a closing `|` was found.
    #[inline(never)]
    fn parse_action_params(&mut self) -> (Vec<ActionParam>, Option<Span>, bool) {
        let open_span = self.bump().span; // '|'
        let mut params = Vec::new();
        while !self.at_param_list_end() {
            if let Some((name, span)) = self.expect_ident("parameter name") {
                params.push(ActionParam { name, span });
                if self.current().kind == TokenKind::Comma {
                    self.bump();
                } else if !self.at_param_list_end() {
                    break;
                }
            } else if self.current().kind == TokenKind::Comma {
                self.bump();
            } else if !self.at_param_list_end() {
                self.bump();
                if self.current().kind == TokenKind::Comma {
                    self.bump();
                }
            }
        }
        let close = self.expect(&TokenKind::Pipe, "'|'");
        if close.is_none() {
            while !self.at_param_list_end() {
                self.bump();
            }
            if self.current().kind == TokenKind::Pipe {
                let end = self.bump().span;
                return (params, Some(open_span.merge(end)), true);
            }
        }
        let end = close.unwrap_or_else(|| self.prev_span());
        (params, Some(open_span.merge(end)), close.is_some())
    }

    #[inline(never)]
    fn parse_action_block(&mut self) -> Option<(Expr, usize, Span)> {
        let start_span = self.current().span;
        if self.depth >= self.max_depth {
            self.parse_diagnostics.push(Diagnostic::coded(
                "syntax.depth",
                format!("maximum nesting depth ({}) exceeded", self.max_depth),
                start_span,
            ));
            self.skip_overdeep_action();
            return None;
        }
        let (params, params_span, had_params_close) = match self.current().kind {
            TokenKind::OrOr => {
                let span = self.bump().span;
                (Vec::new(), Some(span), true)
            }
            TokenKind::Pipe => self.parse_action_params(),
            _ => (Vec::new(), None, true),
        };
        if self.current().kind != TokenKind::LBrace {
            if had_params_close {
                self.parse_diagnostics
                    .push(Diagnostic::new("expected '{'", self.current().span));
            }
            let end = params_span.unwrap_or(start_span);
            let span = start_span.merge(end);
            return Some((Expr::new(ExprKind::Error, span), 1, span));
        }
        self.depth += 1;
        let prev_allow_brace = self.allow_brace_expr;
        self.allow_brace_expr = true;
        self.bump(); // '{'
        let mut stmts = Vec::new();
        let mut max_child_h = 0usize;
        while !matches!(
            self.current().kind,
            TokenKind::RBrace | TokenKind::RParen | TokenKind::Component | TokenKind::Eof
        ) && !self.at_new_declaration()
        {
            let before_pos = self.pos;
            let Some((name, name_span)) = self.expect_ident("statement") else {
                if matches!(
                    self.current().kind,
                    TokenKind::RBrace | TokenKind::RParen | TokenKind::Component | TokenKind::Eof
                ) {
                    break;
                }
                self.bump();
                continue;
            };
            match self.current().kind {
                TokenKind::Eq => {
                    self.bump();
                    if let Some((value, val_h, val_outer)) = self.parse_expr() {
                        if val_h + 1 > self.max_depth {
                            self.parse_diagnostics.push(Diagnostic::coded(
                                "syntax.depth",
                                format!("expression depth exceeds maximum ({})", self.max_depth),
                                name_span.merge(val_outer),
                            ));
                        } else {
                            max_child_h = max_child_h.max(val_h);
                            stmts.push(ActionStmt::Assign(AssignStmt {
                                target: name,
                                target_span: name_span,
                                value,
                                span: name_span.merge(val_outer),
                            }));
                        }
                    } else if !self.at_new_declaration()
                        && !matches!(
                            self.current().kind,
                            TokenKind::Comma
                                | TokenKind::RBrace
                                | TokenKind::RParen
                                | TokenKind::Component
                                | TokenKind::Eof
                        )
                    {
                        self.bump();
                    }
                }
                TokenKind::LParen => {
                    if let Some((args, args_h, close_span)) = self.parse_call_args() {
                        let stmt_span = name_span.merge(close_span);
                        if args_h + 1 > self.max_depth {
                            self.parse_diagnostics.push(Diagnostic::coded(
                                "syntax.depth",
                                format!("expression depth exceeds maximum ({})", self.max_depth),
                                stmt_span,
                            ));
                        } else {
                            max_child_h = max_child_h.max(args_h);
                            stmts.push(ActionStmt::Call(CallStmt {
                                callee: name,
                                callee_span: name_span,
                                args,
                                span: stmt_span,
                            }));
                        }
                    }
                }
                _ => {
                    self.parse_diagnostics
                        .push(Diagnostic::new("expected '=' or '('", self.current().span));
                    if matches!(
                        self.current().kind,
                        TokenKind::RBrace
                            | TokenKind::RParen
                            | TokenKind::Component
                            | TokenKind::Eof
                    ) || self.at_new_declaration()
                    {
                        break;
                    }
                    if self.current().kind == TokenKind::Comma || self.pos == before_pos {
                        self.bump();
                    }
                    continue;
                }
            }
            if matches!(self.current().kind, TokenKind::Comma) {
                self.bump();
            }
        }
        let close_span = self
            .expect(&TokenKind::RBrace, "'}'")
            .unwrap_or_else(|| self.prev_span());
        self.allow_brace_expr = prev_allow_brace;
        self.depth -= 1;
        let span = start_span.merge(close_span);
        Some((
            Expr::new(
                ExprKind::ActionBlock(Box::new(ActionBlock {
                    params,
                    params_span,
                    stmts,
                })),
                span,
            ),
            max_child_h + 1,
            span,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_counter_component() {
        let src = r#"
            component Counter {
                state count: int = 0
                derived doubled: int = count * 2

                view {
                    Column(gap: 12) {
                        Text("Count: {count}", size: 16)
                        Button("+1", on_click: increment)
                    }
                }
            }
        "#;

        let out = parse(src);
        assert!(
            out.diagnostics.is_empty(),
            "diagnostics: {:?}",
            out.diagnostics
        );
        assert_eq!(out.document.components.len(), 1);
        let comp = &out.document.components[0];
        assert_eq!(comp.name, "Counter");
        assert_eq!(comp.fields.len(), 2);
        assert_eq!(comp.view.len(), 1);
        let root = comp.view[0].as_element().unwrap();
        assert_eq!(root.tag, "Column");
        assert_eq!(root.children.len(), 2);
    }

    #[test]
    fn recovers_from_incomplete_input() {
        let src = "component Broken { state x: int = 1 view { Text(\"hi\"";
        let out = parse(src);
        assert!(!out.diagnostics.is_empty());
        assert_eq!(out.document.components.len(), 1);
        assert_eq!(out.document.components[0].name, "Broken");
        assert_eq!(
            out.document.components[0].view_state,
            ViewBlockState::Malformed
        );
        assert_eq!(out.document.components[0].view.len(), 1);
        assert_eq!(
            out.document.components[0].view[0].as_element().unwrap().tag,
            "Text"
        );
    }

    #[test]
    fn field_span_ends_at_initializer_not_next_token() {
        let src = "component C {\n    state n: int = \"x\"\n    view { Text(\"ok\") }\n}";
        let out = parse(src);
        assert!(out.diagnostics.is_empty());
        let field = &out.document.components[0].fields[0];
        let view_offset = src.find("view").unwrap();
        assert!(
            field.span.end <= view_offset,
            "field span {:?} must not overlap `view` at {view_offset}",
            field.span
        );
        assert_eq!(
            &src[field.span.start..field.span.end],
            "state n: int = \"x\""
        );
    }

    #[test]
    fn view_lex_errors_and_delimiter_recovery_preserve_following_component() {
        // 1. Lex error between `view` and `{` marks view Malformed
        let v1 = parse("component C { view @ {} }");
        assert_eq!(
            v1.document.components[0].view_state,
            ViewBlockState::Malformed
        );
        assert!(v1
            .diagnostics
            .iter()
            .any(|d| d.message.contains("unexpected character '@'")));

        // 2. Lex error before `{` with valid body still recovers nodes
        let v2 = parse("component C { view @ { Text(\"ok\") } }");
        assert_eq!(
            v2.document.components[0].view_state,
            ViewBlockState::Malformed
        );
        assert_eq!(v2.document.components[0].view.len(), 1);
        assert_eq!(
            v2.document.components[0].view[0].as_element().unwrap().tag,
            "Text"
        );

        // 3. Independent lex error before or after `view {}` leaves `view` Present
        let before = parse("component C { state x: int = 1 @ view {} }");
        assert_eq!(
            before.document.components[0].view_state,
            ViewBlockState::Present
        );
        let after = parse("component C { view {} @ }");
        assert_eq!(
            after.document.components[0].view_state,
            ViewBlockState::Present
        );

        // 4. Missing `)` inside `A`'s view must NOT steal `}` or swallow `component B`
        let two = parse("component A { view { Text( } } component B { view { Text(\"b\") } }");
        assert_eq!(two.document.components.len(), 2);
        assert_eq!(two.document.components[0].name, "A");
        assert_eq!(
            two.document.components[0].view_state,
            ViewBlockState::Malformed
        );
        assert_eq!(two.document.components[0].view.len(), 1);
        assert_eq!(
            two.document.components[0].view[0].as_element().unwrap().tag,
            "Text"
        );
        assert_eq!(two.document.components[1].name, "B");
        assert_eq!(
            two.document.components[1].view_state,
            ViewBlockState::Present
        );
        assert_eq!(two.document.components[1].view.len(), 1);
        assert_eq!(
            two.document.components[1].view[0].as_element().unwrap().tag,
            "Text"
        );
        assert!(two
            .diagnostics
            .iter()
            .any(|d| d.message.contains("expected ')'")));
    }

    #[test]
    fn enforces_nesting_and_expression_height_limits_and_recovers_next_component() {
        let limit = 4;

        // 1. Nested elements: at boundary (4) succeeds, 5 exceeds limit and recovers component B
        let ok_el = "component A { view { Column { Column { Column { Text(\"ok\") } } } } }";
        let out_ok = parse_with_max_depth(ok_el, limit);
        assert!(out_ok.diagnostics.is_empty(), "{:?}", out_ok.diagnostics);

        let deep_el = "component A { view { Column { Column { Column { Column { Text(\"too deep\") } } } } } } component B { view { Text(\"b\") } }";
        let out_deep = parse_with_max_depth(deep_el, limit);
        assert!(out_deep
            .diagnostics
            .iter()
            .any(|d| d.message.contains("maximum nesting depth")));
        assert_eq!(out_deep.document.components.len(), 2);
        assert_eq!(out_deep.document.components[1].name, "B");
        assert_eq!(
            out_deep.document.components[1].view[0]
                .as_element()
                .unwrap()
                .tag,
            "Text"
        );

        // 2. Parenthesized expressions: 4 nested parens OK, 5 exceeds limit
        let ok_paren = "component A { state x: int = ((((1)))) view { Text(\"ok\") } }";
        assert!(parse_with_max_depth(ok_paren, limit).diagnostics.is_empty());
        let deep_paren = "component A { state x: int = (((((1))))) view { Text(\"ok\") } }";
        assert!(parse_with_max_depth(deep_paren, limit)
            .diagnostics
            .iter()
            .any(|d| d.message.contains("maximum nesting depth")));

        // 3. Nested action blocks
        let deep_action =
            "component A { state x: int = { a = { b = { c = { d = { e = 1 } } } } } view { Text(\"ok\") } }";
        assert!(parse_with_max_depth(deep_action, limit)
            .diagnostics
            .iter()
            .any(|d| d.message.contains("maximum nesting depth")));

        // 4. Flat arithmetic chain: height 4 (`1 + 1 + 1 + 1`) OK, height 5 (`1 + 1 + 1 + 1 + 1`) exceeds
        let ok_flat = "component A { state x: int = 1 + 1 + 1 + 1 view { Text(\"ok\") } }";
        assert!(parse_with_max_depth(ok_flat, limit).diagnostics.is_empty());
        let deep_flat =
            "component A { state x: int = 1 + 1 + 1 + 1 + 1 view { Text(\"ok\") } } component B { view { Text(\"b\") } }";
        let out_flat = parse_with_max_depth(deep_flat, limit);
        assert!(out_flat
            .diagnostics
            .iter()
            .any(|d| d.message.contains("expression depth exceeds maximum")));
        // Format AST with Debug and drop safely, and confirm independent component B parsed cleanly
        let rendered = format!("{:#?}", out_flat.document);
        assert!(rendered.contains("component") || rendered.contains("ComponentDecl"));
        assert_eq!(out_flat.document.components.len(), 2);
        assert_eq!(out_flat.document.components[1].name, "B");
        drop(out_flat);
    }

    fn iterative_expr_height(root: &Expr) -> usize {
        enum Task<'a> {
            Enter(&'a Expr),
            Finish(usize),
        }
        let mut stack = vec![Task::Enter(root)];
        let mut heights: Vec<usize> = Vec::new();
        while let Some(task) = stack.pop() {
            match task {
                Task::Enter(expr) => match &expr.kind {
                    ExprKind::Ident(_)
                    | ExprKind::String(_)
                    | ExprKind::Int(_)
                    | ExprKind::Float(_)
                    | ExprKind::Bool(_)
                    | ExprKind::None
                    | ExprKind::Error => heights.push(1),
                    ExprKind::Binary { lhs, rhs, .. }
                    | ExprKind::Compare { lhs, rhs, .. }
                    | ExprKind::Logical { lhs, rhs, .. } => {
                        stack.push(Task::Finish(2));
                        stack.push(Task::Enter(rhs));
                        stack.push(Task::Enter(lhs));
                    }
                    ExprKind::Unary { operand, .. } => {
                        stack.push(Task::Finish(1));
                        stack.push(Task::Enter(operand));
                    }
                    ExprKind::ActionBlock(block) => {
                        let mut count = 0usize;
                        for stmt in &block.stmts {
                            match stmt {
                                ActionStmt::Assign(_) => count += 1,
                                ActionStmt::Call(call) => count += call.args.len(),
                            }
                        }
                        if count == 0 {
                            heights.push(1);
                        } else {
                            stack.push(Task::Finish(count));
                            for stmt in block.stmts.iter().rev() {
                                match stmt {
                                    ActionStmt::Assign(assign) => {
                                        stack.push(Task::Enter(&assign.value));
                                    }
                                    ActionStmt::Call(call) => {
                                        stack.extend(
                                            call.args.iter().rev().map(|a| Task::Enter(&a.value)),
                                        );
                                    }
                                }
                            }
                        }
                    }
                    ExprKind::Some(args) => {
                        stack.push(Task::Finish(args.len()));
                        stack.extend(args.iter().rev().map(|a| Task::Enter(&a.value)));
                    }
                    ExprKind::List(items) => {
                        stack.push(Task::Finish(items.len()));
                        stack.extend(items.iter().rev().map(Task::Enter));
                    }
                    ExprKind::Call(call) => {
                        stack.push(Task::Finish(call.args.len()));
                        stack.extend(call.args.iter().rev().map(|a| Task::Enter(&a.value)));
                    }
                    ExprKind::Field { target, .. } => {
                        stack.push(Task::Finish(1));
                        stack.push(Task::Enter(target));
                    }
                    ExprKind::MethodCall(call) => {
                        stack.push(Task::Finish(1 + call.args.len()));
                        stack.extend(call.args.iter().rev().map(|a| Task::Enter(&a.value)));
                        stack.push(Task::Enter(&call.target));
                    }
                    ExprKind::If(cond_expr) => {
                        stack.push(Task::Finish(cond_expr.branches.len() * 2 + 1));
                        stack.push(Task::Enter(&cond_expr.else_value));
                        for branch in cond_expr.branches.iter().rev() {
                            stack.push(Task::Enter(&branch.value));
                            stack.push(Task::Enter(&branch.condition));
                        }
                    }
                },
                Task::Finish(count) => {
                    let mut max_c = 0usize;
                    for _ in 0..count {
                        max_c = max_c.max(heights.pop().unwrap_or(0));
                    }
                    heights.push(max_c + 1);
                }
            }
        }
        heights.pop().unwrap_or(0)
    }

    #[test]
    fn overdeep_skip_preserves_outer_delimiters_and_action_block_height_is_enforced() {
        // 1. Missing `)` inside over-deep paren must NOT eat view's `}`, preserving A.keep AND B
        let src =
            "component A { view { Text((1 } state keep: int = 7 } component B { view { Text(\"b\") } }";
        let out = parse_with_max_depth(src, 1);
        assert_eq!(out.document.components.len(), 2);
        assert_eq!(out.document.components[0].name, "A");
        assert!(
            out.document.components[0]
                .fields
                .iter()
                .any(|f| f.name == "keep"),
            "A.keep must be preserved, got: {:?}",
            out.document.components[0].fields
        );
        assert_eq!(out.document.components[1].name, "B");
        assert_eq!(
            out.document.components[1].view_state,
            ViewBlockState::Present
        );

        // 2. Missing `}` inside over-deep action block stops before outer `)`
        let src2 =
            "component A { view { Button(\"x\", on_click: { a = { b = 1 ) } state keep: int = 1 }";
        let out2 = parse_with_max_depth(src2, 2);
        assert!(out2.document.components[0]
            .fields
            .iter()
            .any(|f| f.name == "keep"));

        // 3. Action block real height: limit=2 accepts `{ n = 1 }` (height 2), rejects `{ n = n + 1 }` (height 3)
        let ok_act = "component A { state n: int = 0 view { Button(\"x\", on_click: { n = 1 }) } }";
        let out_ok = parse_with_max_depth(ok_act, 2);
        assert!(out_ok.diagnostics.is_empty(), "{:?}", out_ok.diagnostics);
        let ok_expr = &out_ok.document.components[0].view[0]
            .as_element()
            .unwrap()
            .named_args[0]
            .value;
        assert_eq!(iterative_expr_height(ok_expr), 2);

        let tall_act =
            "component A { state n: int = 0 view { Button(\"x\", on_click: { n = n + 1 }) } }";
        let out_tall = parse_with_max_depth(tall_act, 2);
        assert!(out_tall
            .diagnostics
            .iter()
            .any(|d| d.message.contains("expression depth exceeds maximum")));
        let tall_expr = &out_tall.document.components[0].view[0]
            .as_element()
            .unwrap()
            .named_args[0]
            .value;
        assert!(
            iterative_expr_height(tall_expr) <= 2,
            "recovered action block AST height must stay within limit"
        );

        // 4. Multiple views with lex errors before, inside, and after each block
        let multi = "component A { state x: int = 1 @ view {} } component B { view { @ } } component C { view {} @ }";
        let out_m = parse(multi);
        assert_eq!(out_m.document.components.len(), 3);
        assert_eq!(
            out_m.document.components[0].view_state,
            ViewBlockState::Present
        );
        assert_eq!(
            out_m.document.components[1].view_state,
            ViewBlockState::Malformed
        );
        assert_eq!(
            out_m.document.components[2].view_state,
            ViewBlockState::Present
        );
    }

    #[test]
    fn parse_with_max_depth_clamps_to_hard_cap_recovers_and_drops_safely() {
        // Requesting an arbitrarily large depth (usize::MAX) clamps to HARD_MAX_NESTING_DEPTH.
        let mut at_cap = String::from("component AtCap { view { ");
        for _ in 0..HARD_MAX_NESTING_DEPTH {
            at_cap.push_str("Column { ");
        }
        for _ in 0..HARD_MAX_NESTING_DEPTH {
            at_cap.push_str("} ");
        }
        at_cap.push_str("} }");
        let out_ok = parse_with_max_depth(&at_cap, usize::MAX);
        assert!(out_ok.diagnostics.is_empty(), "{:?}", out_ok.diagnostics);
        drop(out_ok);

        // Exceeding the effective hard cap reports a depth diagnostic, recovers the following
        // component cleanly, and drops the AST without stack overflow.
        let over = HARD_MAX_NESTING_DEPTH + 16;
        let mut too_deep = String::from("component TooDeep { view { ");
        for _ in 0..over {
            too_deep.push_str("Column { ");
        }
        for _ in 0..over {
            too_deep.push_str("} ");
        }
        too_deep.push_str("} } component Next { view { Text(\"ok\") } }");
        let out_over = parse_with_max_depth(&too_deep, usize::MAX);
        assert!(
            out_over
                .diagnostics
                .iter()
                .any(|d| d.message.contains("maximum nesting depth (256) exceeded")),
            "{:?}",
            out_over.diagnostics
        );
        assert_eq!(out_over.document.components.len(), 2);
        assert_eq!(out_over.document.components[1].name, "Next");
        assert_eq!(
            out_over.document.components[1].view_state,
            ViewBlockState::Present
        );
        drop(out_over);
    }

    /// Deterministic fully parenthesized rendering used to check precedence and associativity.
    fn render(expr: &Expr) -> String {
        match &expr.kind {
            ExprKind::Ident(name) => name.clone(),
            ExprKind::Int(v) => v.to_string(),
            ExprKind::Float(v) => format!("{v:?}"),
            ExprKind::Bool(v) => v.to_string(),
            ExprKind::None => "none".to_string(),
            ExprKind::Some(args) => format!("some({})", render_args(args)),
            ExprKind::String(s) => format!("{:?}", s.as_str()),
            ExprKind::Error => "<error>".to_string(),
            ExprKind::ActionBlock(_) => "<action>".to_string(),
            ExprKind::List(items) => format!(
                "[{}]",
                items.iter().map(render).collect::<Vec<_>>().join(", ")
            ),
            ExprKind::Call(call) => format!("{}({})", call.name, render_args(&call.args)),
            ExprKind::Field { target, name, .. } => format!("{}.{name}", render(target)),
            ExprKind::MethodCall(call) => format!(
                "{}.{}({})",
                render(&call.target),
                call.name,
                render_args(&call.args)
            ),
            ExprKind::Binary { op, lhs, rhs } => {
                let sym = match op {
                    BinOp::Add => "+",
                    BinOp::Sub => "-",
                    BinOp::Mul => "*",
                    BinOp::Div => "/",
                };
                format!("({} {sym} {})", render(lhs), render(rhs))
            }
            ExprKind::Compare { op, lhs, rhs } => {
                let sym = match op {
                    CompareOp::Eq => "==",
                    CompareOp::Ne => "!=",
                    CompareOp::Lt => "<",
                    CompareOp::Le => "<=",
                    CompareOp::Gt => ">",
                    CompareOp::Ge => ">=",
                };
                format!("({} {sym} {})", render(lhs), render(rhs))
            }
            ExprKind::Logical { op, lhs, rhs } => {
                let sym = match op {
                    LogicOp::And => "&&",
                    LogicOp::Or => "||",
                };
                format!("({} {sym} {})", render(lhs), render(rhs))
            }
            ExprKind::Unary { op, operand } => {
                let sym = match op {
                    UnaryOp::Neg => "-",
                    UnaryOp::Not => "!",
                };
                format!("({sym}{})", render(operand))
            }
            ExprKind::If(cond_expr) => {
                let mut out = String::from("(if ");
                for (idx, branch) in cond_expr.branches.iter().enumerate() {
                    if idx > 0 {
                        out.push_str(" else if ");
                    }
                    out.push_str(&render(&branch.condition));
                    out.push_str(" { ");
                    out.push_str(&render(&branch.value));
                    out.push_str(" }");
                }
                out.push_str(" else { ");
                out.push_str(&render(&cond_expr.else_value));
                out.push_str(" })");
                out
            }
        }
    }

    fn render_args(args: &[CallArg]) -> String {
        args.iter()
            .map(|arg| match &arg.name {
                Some((name, _)) => format!("{name}: {}", render(&arg.value)),
                None => render(&arg.value),
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn parse_field_expr(expr_src: &str, depth: usize) -> (Option<Expr>, Vec<Diagnostic>) {
        let src = format!("component C {{ state x = {expr_src} view {{ Text(\"ok\") }} }}");
        let mut out = parse_with_max_depth(&src, depth);
        let init = out.document.components[0].fields.remove(0).init;
        (init, out.diagnostics)
    }

    fn shape(expr_src: &str) -> String {
        let (init, diagnostics) = parse_field_expr(expr_src, DEFAULT_MAX_NESTING_DEPTH);
        assert!(diagnostics.is_empty(), "{expr_src}: {diagnostics:?}");
        render(&init.expect("initializer"))
    }

    #[test]
    fn operator_precedence_and_associativity_follow_the_table() {
        for (source, expected) in [
            // Prefix binds tighter than `*`, and prefixes nest right to left.
            ("-a * b", "((-a) * b)"),
            ("!a && b", "((!a) && b)"),
            ("- - a", "(-(-a))"),
            ("!-a", "(!(-a))"),
            ("-!a", "(-(!a))"),
            ("a - -b", "(a - (-b))"),
            ("a*-b", "(a * (-b))"),
            // `*` and `/` bind tighter than `+` and `-`; both levels are left associative.
            ("a + b * c", "(a + (b * c))"),
            ("a - b - c", "((a - b) - c)"),
            ("a / b * c", "((a / b) * c)"),
            // Arithmetic binds tighter than comparison.
            ("a + 1 < b * 2", "((a + 1) < (b * 2))"),
            ("a == b + 1", "(a == (b + 1))"),
            // Comparison binds tighter than `&&`, which binds tighter than `||`.
            ("a < b && c > d", "((a < b) && (c > d))"),
            ("a || b && c", "(a || (b && c))"),
            ("a && b || c", "((a && b) || c)"),
            ("a || b || c", "((a || b) || c)"),
            ("a && b && c", "((a && b) && c)"),
            // Parentheses override everything, including the no-chaining rule.
            ("(a || b) && c", "((a || b) && c)"),
            ("(a == b) == c", "((a == b) == c)"),
            ("a == (b == c)", "(a == (b == c))"),
            ("-(a + b)", "(-(a + b))"),
            // Every comparison operator.
            ("a == b", "(a == b)"),
            ("a != b", "(a != b)"),
            ("a < b", "(a < b)"),
            ("a <= b", "(a <= b)"),
            ("a > b", "(a > b)"),
            ("a >= b", "(a >= b)"),
            // Operators work without surrounding whitespace.
            ("a<=b", "(a <= b)"),
            ("a>=-b", "(a >= (-b))"),
            ("a!=!b", "(a != (!b))"),
            // Conditional expressions have primary precedence.
            ("-if a { 1 } else { 2 }", "(-(if a { 1 } else { 2 }))"),
            ("!if a { b } else { c }", "(!(if a { b } else { c }))"),
            ("if a { 1 } else { 2 } + 3", "((if a { 1 } else { 2 }) + 3)"),
            (
                "if a { xs } else { ys }.len()",
                "(if a { xs } else { ys }).len()",
            ),
            (
                "if a { r1 } else { r2 }.title",
                "(if a { r1 } else { r2 }).title",
            ),
            (
                "1 + if a { 1 } else { 2 } * 3",
                "(1 + ((if a { 1 } else { 2 }) * 3))",
            ),
            (
                "if a || b { 1 } else { 2 }",
                "(if (a || b) { 1 } else { 2 })",
            ),
            (
                "if a { 1 } else if b { 2 } else { 3 } + 4",
                "((if a { 1 } else if b { 2 } else { 3 }) + 4)",
            ),
            (
                "if a { 1 + 2 } else { 3 * 4 }",
                "(if a { (1 + 2) } else { (3 * 4) })",
            ),
            (
                "if a { if b { 1 } else { 2 } } else { 3 }",
                "(if a { (if b { 1 } else { 2 }) } else { 3 })",
            ),
            (
                "if (if a { b } else { c }) { 1 } else { 2 }",
                "(if (if a { b } else { c }) { 1 } else { 2 })",
            ),
            (
                "if a { 1 } else { 2 } == 1 && ok",
                "(((if a { 1 } else { 2 }) == 1) && ok)",
            ),
            (
                "-if a { xs } else { ys }.len()",
                "(-(if a { xs } else { ys }).len())",
            ),
        ] {
            assert_eq!(shape(source), expected, "{source}");
        }
    }

    #[test]
    fn prefix_operator_spans_cover_the_operand() {
        let src = "component C { state x = - (a + 1) view { Text(\"ok\") } }";
        let out = parse(src);
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
        let init = out.document.components[0].fields[0].init.as_ref().unwrap();
        assert_eq!(&src[init.span.start..init.span.end], "- (a + 1)");
        let ExprKind::Unary { operand, .. } = &init.kind else {
            panic!("expected unary expression");
        };
        assert_eq!(&src[operand.span.start..operand.span.end], "a + 1");
    }

    #[test]
    fn chained_comparisons_report_one_expected_diagnostic_at_the_second_operator() {
        for (source, second) in [
            ("a < b < c", "<"),
            ("a == b == c", "=="),
            ("a < b == c != d", "=="),
            ("a < b < c < d", "<"),
        ] {
            let src = format!("component C {{ state x = {source} view {{ Text(\"ok\") }} }}");
            let out = parse(&src);
            assert_eq!(out.diagnostics.len(), 1, "{source}: {:?}", out.diagnostics);
            let diagnostic = &out.diagnostics[0];
            assert_eq!(diagnostic.code, "syntax.expected", "{source}");
            assert_eq!(
                &src[diagnostic.span.start..diagnostic.span.end],
                second,
                "{source}"
            );
            let init = out.document.components[0].fields[0].init.as_ref().unwrap();
            assert_eq!(init.kind, ExprKind::Error, "{source}");
            assert_eq!(&src[init.span.start..init.span.end], source, "{source}");
            assert_eq!(out.document.components[0].view.len(), 1, "{source}");
        }
        // A chain still ends at `&&`, which stays a normal operator around the error node.
        assert_eq!(
            parse("component C { state x = a < b < c && d view { Text(\"ok\") } }")
                .diagnostics
                .len(),
            1
        );
    }

    #[test]
    fn new_operators_recover_from_a_missing_operand_like_plus() {
        for operator in ["<", "<=", ">", ">=", "==", "!=", "&&", "||"] {
            for tail in ["", " view { Text(\"ok\") }", " state m = zz view {}"] {
                let plus = parse(&format!("component C {{ state x = n + {tail} }}"));
                let new = parse(&format!("component C {{ state x = n {operator} {tail} }}"));
                let codes = |out: &ParseOutput| -> Vec<&'static str> {
                    out.diagnostics.iter().map(|d| d.code).collect()
                };
                assert_eq!(codes(&plus), codes(&new), "{operator} / {tail}");
                assert_eq!(
                    plus.document.components[0].fields.len(),
                    new.document.components[0].fields.len(),
                    "{operator} / {tail}"
                );
            }
        }
    }

    #[test]
    fn invalid_character_before_a_prefix_operand_reports_only_the_character() {
        for source in [
            "component A { view { Text(\"x\" @ -1) } }",
            "component A { view { Text(\"x\" @ !flag) } }",
            "component A { view { Text(\"x\" @ - - !n) } }",
            "component A { view { Text(\"x\" @ -1 < 2 && ok) } }",
            "component A { state n = 1 + @ -1 view { Text(\"x\") } }",
        ] {
            let out = parse(source);
            let codes: Vec<&str> = out.diagnostics.iter().map(|d| d.code).collect();
            assert_eq!(codes, vec!["syntax.character"], "{source}");
        }
    }

    #[test]
    fn prefix_chains_respect_the_height_limit_without_recursing() {
        // `-` repeated k times over a name has height k + 1.
        let limit = 4;
        let chain = |k: usize, op: &str| format!("{}x", op.repeat(k));
        let (init, diagnostics) = parse_field_expr(&chain(3, "-"), limit);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(iterative_expr_height(&init.unwrap()), 4);

        for op in ["-", "!", "- ", "! "] {
            let (init, diagnostics) = parse_field_expr(&chain(4, op), limit);
            let codes: Vec<&str> = diagnostics.iter().map(|d| d.code).collect();
            assert_eq!(codes, vec!["syntax.depth"], "{op:?}");
            assert_eq!(init.expect("error node").kind, ExprKind::Error);
        }

        // The prefix run counts together with the operand's own height.
        let (_, diagnostics) = parse_field_expr("-(a + b + c)", limit);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let (_, diagnostics) = parse_field_expr("-(a + b + c + d)", limit);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, "syntax.depth");
        let (_, diagnostics) = parse_field_expr("--(a + b + c)", limit);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, "syntax.depth");

        // A huge run reports once and neither parsing nor dropping recurses.
        let long = chain(200_000, "-");
        let src =
            format!("component C {{ state x = {long} state keep = 1 view {{ Text(\"ok\") }} }}");
        for depth in [DEFAULT_MAX_NESTING_DEPTH, usize::MAX] {
            let out = parse_with_max_depth(&src, depth);
            let codes: Vec<&str> = out.diagnostics.iter().map(|d| d.code).collect();
            assert_eq!(codes, vec!["syntax.depth"]);
            assert_eq!(out.document.components[0].fields.len(), 2);
            drop(out);
        }

        // A run exactly at the hard cap builds a deep chain that must still drop safely.
        let at_cap = chain(HARD_MAX_NESTING_DEPTH - 1, "!");
        let (init, diagnostics) = parse_field_expr(&at_cap, usize::MAX);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(
            iterative_expr_height(&init.unwrap()),
            HARD_MAX_NESTING_DEPTH
        );
    }

    #[test]
    fn long_logical_and_comparison_chains_respect_the_height_limit() {
        let limit = 4;
        for joiner in ["&&", "||", "+", "*"] {
            let join = |n: usize| vec!["a"; n].join(&format!(" {joiner} "));
            let (_, diagnostics) = parse_field_expr(&join(4), limit);
            assert!(diagnostics.is_empty(), "{joiner}: {diagnostics:?}");
            let (_, diagnostics) = parse_field_expr(&join(5), limit);
            assert_eq!(diagnostics.len(), 1, "{joiner}");
            assert_eq!(diagnostics[0].code, "syntax.depth", "{joiner}");
        }

        // Mixed operators: the height of `a && b && c && d && e` is 5, one over the limit.
        let src = format!(
            "component A {{ state x = {} view {{ Text(\"ok\") }} }} component B {{ view {{ Text(\"b\") }} }}",
            "a && b && c && d && e"
        );
        let out = parse_with_max_depth(&src, limit);
        let codes: Vec<&str> = out.diagnostics.iter().map(|d| d.code).collect();
        assert_eq!(codes, vec!["syntax.depth"]);
        assert_eq!(out.document.components.len(), 2);

        // The skipped tail also covers new operators and prefixes inside it.
        let src = "component A { state x = a && b && c && d && -e < !f || g view { Text(\"ok\") } } component B { view { Text(\"b\") } }";
        let out = parse_with_max_depth(src, limit);
        let codes: Vec<&str> = out.diagnostics.iter().map(|d| d.code).collect();
        assert_eq!(codes, vec!["syntax.depth"]);
        assert_eq!(out.document.components.len(), 2);
        assert_eq!(out.document.components[0].view.len(), 1);

        // A long `&&` chain well over the default limit is one depth diagnostic.
        let long = vec!["a"; 500].join(" && ");
        let (_, diagnostics) = parse_field_expr(&long, DEFAULT_MAX_NESTING_DEPTH);
        let codes: Vec<&str> = diagnostics.iter().map(|d| d.code).collect();
        assert_eq!(codes, vec!["syntax.depth"]);
    }

    #[test]
    fn long_alternating_invalid_characters_and_prefix_operators_do_not_recurse() {
        let n = 100_000;
        for unit in ["@ -", "@ !", "@ - @ !", "- @ ", "! @ "] {
            let run = unit.repeat(n);
            for operand in ["1", "x", ""] {
                let src = format!(
                    "component C {{ state x = 1 state e = {run} {operand} state keep = 1 view {{ Text(\"ok\") }} }}"
                );
                for depth in [DEFAULT_MAX_NESTING_DEPTH, usize::MAX] {
                    let out = parse_with_max_depth(&src, depth);
                    // Every invalid character reports once; nothing else is reported for the run.
                    assert!(
                        out.diagnostics
                            .iter()
                            .all(|d| d.code == "syntax.character" || d.code == "syntax.expected"),
                        "{unit:?}: {:?}",
                        out.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>()
                    );
                    let count = out
                        .diagnostics
                        .iter()
                        .filter(|d| d.code == "syntax.character")
                        .count();
                    assert_eq!(count, unit.matches(['@']).count() * n, "{unit:?}");
                    let fields = &out.document.components[0].fields;
                    assert!(
                        fields.iter().any(|f| f.name == "keep"),
                        "{unit:?} {operand:?}"
                    );
                    assert_eq!(out.document.components[0].view.len(), 1);
                    drop(out);
                }
            }
        }
    }

    #[test]
    fn long_alternating_invalid_characters_and_prefix_parentheses_stay_bounded() {
        // The run opens `n` parentheses that never close. Over the nesting limit the parser
        // skips the unbalanced group iteratively, exactly as it does for a plain `(` run; the
        // skip stops at the next `component`, which is preserved.
        let n = 100_000;
        for unit in ["@ -(", "@ !(", "@ (", "- @ (", "("] {
            let run = unit.repeat(n);
            let src = format!(
                "component C {{ state e = {run} 1 state keep = 1 view {{ Text(\"ok\") }} }} component Next {{ state keep = 1 view {{ Text(\"n\") }} }}"
            );
            for depth in [DEFAULT_MAX_NESTING_DEPTH, usize::MAX] {
                let out = parse_with_max_depth(&src, depth);
                let mut codes: Vec<&str> = out.diagnostics.iter().map(|d| d.code).collect();
                codes.sort_unstable();
                codes.dedup();
                assert!(
                    codes.iter().all(|c| {
                        ["syntax.character", "syntax.depth", "syntax.expected"].contains(c)
                    }),
                    "{unit:?}: {codes:?}"
                );
                assert!(codes.contains(&"syntax.depth"), "{unit:?}: {codes:?}");
                // Diagnostics are bounded by the number of tokens, not by the nesting.
                assert!(out.diagnostics.len() <= 4 * n + 8, "{unit:?}");
                let next = out.document.components.last().expect("components");
                assert_eq!(next.name, "Next", "{unit:?}: {codes:?}");
                assert!(next.fields.iter().any(|f| f.name == "keep"), "{unit:?}");
                assert_eq!(next.view.len(), 1, "{unit:?}");
                drop(out);
            }
        }
    }

    #[test]
    fn nested_groups_at_the_hard_cap_parse_on_a_default_test_stack() {
        // Every shape nests `HARD_MAX_NESTING_DEPTH` groups, each with its own operators, so the
        // recursive path through all binary levels runs at the clamped limit. Test threads have
        // 2 MiB stacks, which is smaller than a typical main thread in release builds.
        for unit in [
            "(",
            "1 + (",
            "a && (b || (",
            "-(",
            "!(a < (",
            "@ -(",
            "a * -(",
        ] {
            let depth = HARD_MAX_NESTING_DEPTH;
            let src = format!(
                "component C {{ state e = {}1 view {{ Text(\"ok\") }} }} component Next {{ view {{ Text(\"n\") }} }}",
                unit.repeat(depth - 1)
            );
            let out = parse_with_max_depth(&src, usize::MAX);
            assert_eq!(out.document.components.len(), 2, "{unit:?}");
            // One level past the cap is reported and does not recurse further.
            let over = format!(
                "component C {{ state e = {}1 view {{ Text(\"ok\") }} }} component Next {{ view {{ Text(\"n\") }} }}",
                unit.repeat(depth + 40)
            );
            let out = parse_with_max_depth(&over, usize::MAX);
            assert!(
                out.diagnostics.iter().any(|d| d.code == "syntax.depth"),
                "{unit:?}"
            );
            assert_eq!(out.document.components.last().unwrap().name, "Next");
        }
    }
}
