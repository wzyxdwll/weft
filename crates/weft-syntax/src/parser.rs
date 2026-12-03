use crate::{
    AssignStmt, BinOp, ComponentDecl, Diagnostic, Document, ElementNode, Expr, ExprKind, FieldDecl,
    FieldKind, ImportDecl, Lexer, NamedArg, Span, StyleDecl, StyleEntry, StyleValue, Token,
    TokenKind, ViewBlockState,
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
    };
    let document = parser.parse_document();
    let mut diagnostics = parser.lex_diagnostics;
    diagnostics.extend(parser.parse_diagnostics);
    ParseOutput {
        document,
        diagnostics,
    }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    lex_diagnostics: Vec<Diagnostic>,
    parse_diagnostics: Vec<Diagnostic>,
    depth: usize,
    max_depth: usize,
}

impl Parser {
    fn keyword(&self, offset: usize, word: &str) -> bool {
        matches!(&self.peek(offset).kind, TokenKind::Ident(name) if name == word)
    }

    // Contextual keywords preserve existing identifiers such as a field named `style`.
    fn at_new_declaration(&self) -> bool {
        let style_offset = usize::from(self.keyword(0, "pub"));
        (self.keyword(style_offset, "style")
            && matches!(self.peek(style_offset + 1).kind, TokenKind::Ident(_))
            && self.peek(style_offset + 2).kind == TokenKind::LBrace)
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
                TokenKind::RParen | TokenKind::RBrace => {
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
            TokenKind::Plus | TokenKind::Minus | TokenKind::Star | TokenKind::Slash
        ) {
            self.bump();
            if self.at_new_declaration() {
                break;
            }
            match self.current().kind {
                TokenKind::LParen => self.skip_balanced(TokenKind::LParen, TokenKind::RParen),
                TokenKind::LBrace => self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace),
                TokenKind::Ident(_)
                | TokenKind::StringLit(_)
                | TokenKind::IntLit(_)
                | TokenKind::FloatLit(_)
                | TokenKind::BoolLit(_)
                | TokenKind::InvalidNumber => {
                    self.bump();
                }
                _ => break,
            }
        }
    }

    fn parse_document(&mut self) -> Document {
        let mut document = Document::default();
        while !matches!(self.current().kind, TokenKind::Eof) {
            if matches!(self.current().kind, TokenKind::Component) {
                if let Some(comp) = self.parse_component() {
                    document.components.push(comp);
                }
            } else if self.keyword(0, "import") {
                if let Some(import) = self.parse_import() {
                    document.imports.push(import);
                }
            } else if self.keyword(0, "style") || self.keyword(0, "pub") {
                if let Some(style) = self.parse_style() {
                    document.styles.push(style);
                }
            } else {
                let tok = self.bump();
                self.parse_diagnostics.push(Diagnostic::new(
                    "expected component, style or import declaration at top level",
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
                    "expected `style` after `pub`",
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
                self.style_atom().into_iter().collect()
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

    fn style_atom(&mut self) -> Option<StyleValue> {
        let negative = self.current().kind == TokenKind::Minus;
        if negative {
            self.bump();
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

    fn style_args(&mut self) -> Vec<StyleValue> {
        self.bump(); // '('
        let mut args = Vec::new();
        while self.current().kind != TokenKind::RParen {
            let Some(arg) = self.style_atom() else { break };
            args.push(arg);
            if self.current().kind != TokenKind::Comma {
                break;
            }
            self.bump();
        }
        self.expect(&TokenKind::RParen, "')'");
        args
    }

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
            let args = self.style_args();
            modifiers.push(StyleEntry {
                name,
                args,
                span: start.merge(self.prev_span()),
            });
        }
        modifiers
    }

    fn parse_component(&mut self) -> Option<ComponentDecl> {
        let start = self.bump().span; // `component`
        let (name, _) = self.expect_ident("component name")?;
        self.expect(&TokenKind::LBrace, "'{'")?;

        let mut fields = Vec::new();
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
            fields,
            view_state,
            view,
            span: start.merge(end),
        })
    }

    fn parse_field(&mut self, kind: FieldKind) -> Option<FieldDecl> {
        let start = self.bump().span;
        let (name, name_span) = self.expect_ident("field name")?;
        let mut end = name_span;

        let ty = if matches!(self.current().kind, TokenKind::Colon) {
            self.bump();
            if let Some((ty_name, ty_span)) = self.expect_ident("type name") {
                end = ty_span;
                Some(ty_name)
            } else {
                None
            }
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
            ty,
            init,
            span: start.merge(end),
        })
    }

    fn parse_view_block(&mut self) -> (Vec<ElementNode>, bool) {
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
            if let Some(el) = self.parse_element() {
                nodes.push(el);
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

    fn parse_element(&mut self) -> Option<ElementNode> {
        if self.depth >= self.max_depth {
            let span = self.current().span;
            self.parse_diagnostics.push(Diagnostic::coded(
                "syntax.depth",
                format!("maximum nesting depth ({}) exceeded", self.max_depth),
                span,
            ));
            self.skip_overdeep_element();
            return None;
        }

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
                if let Some(child) = self.parse_element() {
                    children.push(child);
                } else if self.pos == before_pos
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
            TokenKind::StringLit(_)
            | TokenKind::IntLit(_)
            | TokenKind::FloatLit(_)
            | TokenKind::BoolLit(_)
            | TokenKind::InvalidNumber
            | TokenKind::LParen => true,
            _ => false,
        }
    }

    fn parse_expr(&mut self) -> Option<(Expr, usize, Span)> {
        let (mut expr, mut height, mut outer_span) = self.parse_additive()?;
        if self.raw_current().kind == TokenKind::InvalidChar {
            let start = outer_span;
            let mut end = start;
            while self.raw_current().kind == TokenKind::InvalidChar {
                while matches!(
                    self.raw_current().kind,
                    TokenKind::InvalidChar | TokenKind::Eq
                ) {
                    end = self.bump_raw().span;
                }
                if self.can_start_recovery_operand() {
                    if let Some((_, _, rhs_outer)) = self.parse_additive() {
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

    fn parse_additive(&mut self) -> Option<(Expr, usize, Span)> {
        let (mut lhs, mut lhs_h, mut lhs_outer) = self.parse_multiplicative()?;
        loop {
            let op = match self.raw_current().kind {
                TokenKind::Plus => BinOp::Add,
                TokenKind::Minus => BinOp::Sub,
                _ => break,
            };
            let op_span = self.raw_current().span;
            if lhs_h >= self.max_depth {
                self.parse_diagnostics.push(Diagnostic::coded(
                    "syntax.depth",
                    format!("expression depth exceeds maximum ({})", self.max_depth),
                    op_span,
                ));
                self.skip_flat_expr_tail();
                break;
            }
            self.bump_raw();
            let (rhs, rhs_h, rhs_outer) = self.parse_multiplicative()?;
            let next_h = lhs_h.max(rhs_h) + 1;
            if next_h > self.max_depth {
                self.parse_diagnostics.push(Diagnostic::coded(
                    "syntax.depth",
                    format!("expression depth exceeds maximum ({})", self.max_depth),
                    op_span,
                ));
                self.skip_flat_expr_tail();
                break;
            }
            let span = lhs_outer.merge(rhs_outer);
            lhs = Expr::new(
                ExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            );
            lhs_outer = span;
            lhs_h = next_h;
        }
        Some((lhs, lhs_h, lhs_outer))
    }

    fn parse_multiplicative(&mut self) -> Option<(Expr, usize, Span)> {
        let (mut lhs, mut lhs_h, mut lhs_outer) = self.parse_primary()?;
        loop {
            let op = match self.raw_current().kind {
                TokenKind::Star => BinOp::Mul,
                TokenKind::Slash => BinOp::Div,
                _ => break,
            };
            let op_span = self.raw_current().span;
            if lhs_h >= self.max_depth {
                self.parse_diagnostics.push(Diagnostic::coded(
                    "syntax.depth",
                    format!("expression depth exceeds maximum ({})", self.max_depth),
                    op_span,
                ));
                self.skip_flat_expr_tail();
                break;
            }
            self.bump_raw();
            let (rhs, rhs_h, rhs_outer) = self.parse_primary()?;
            let next_h = lhs_h.max(rhs_h) + 1;
            if next_h > self.max_depth {
                self.parse_diagnostics.push(Diagnostic::coded(
                    "syntax.depth",
                    format!("expression depth exceeds maximum ({})", self.max_depth),
                    op_span,
                ));
                self.skip_flat_expr_tail();
                break;
            }
            let span = lhs_outer.merge(rhs_outer);
            lhs = Expr::new(
                ExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            );
            lhs_outer = span;
            lhs_h = next_h;
        }
        Some((lhs, lhs_h, lhs_outer))
    }

    fn parse_primary(&mut self) -> Option<(Expr, usize, Span)> {
        if self.raw_current().kind == TokenKind::InvalidChar {
            let start = self.bump_raw().span;
            let mut end = start;
            while matches!(
                self.raw_current().kind,
                TokenKind::InvalidChar | TokenKind::Eq
            ) {
                end = self.bump_raw().span;
            }
            if self.can_start_recovery_operand() {
                if let Some((_, _, rhs_outer)) = self.parse_primary() {
                    end = rhs_outer;
                }
            }
            let span = start.merge(end);
            return Some((Expr::new(ExprKind::Error, span), 1, span));
        }
        match &self.current().kind {
            TokenKind::Ident(_) if !self.at_new_declaration() => {
                let tok = self.bump();
                if let TokenKind::Ident(s) = tok.kind {
                    Some((Expr::new(ExprKind::Ident(s), tok.span), 1, tok.span))
                } else {
                    unreachable!()
                }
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
            TokenKind::InvalidNumber => {
                let span = self.bump().span;
                Some((Expr::new(ExprKind::Error, span), 1, span))
            }
            TokenKind::LParen => {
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
                self.bump();
                let inner = self.parse_expr();
                let close_span = self
                    .expect(&TokenKind::RParen, "')'")
                    .unwrap_or_else(|| self.prev_span());
                self.depth -= 1;
                inner.map(|(expr, h, _)| (expr, h, open_span.merge(close_span)))
            }
            TokenKind::LBrace => self.parse_action_block(),
            _ => {
                let span = self.current().span;
                self.parse_diagnostics
                    .push(Diagnostic::new("expected expression", span));
                None
            }
        }
    }

    fn parse_action_block(&mut self) -> Option<(Expr, usize, Span)> {
        let open_span = self.current().span;
        if self.depth >= self.max_depth {
            self.parse_diagnostics.push(Diagnostic::coded(
                "syntax.depth",
                format!("maximum nesting depth ({}) exceeded", self.max_depth),
                open_span,
            ));
            self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
            return None;
        }
        self.depth += 1;
        self.bump(); // '{'
        let mut stmts = Vec::new();
        let mut max_child_h = 0usize;
        while !matches!(
            self.current().kind,
            TokenKind::RBrace | TokenKind::RParen | TokenKind::Component | TokenKind::Eof
        ) && !self.at_new_declaration()
        {
            let before_pos = self.pos;
            let Some((target, target_span)) = self.expect_ident("assignment target") else {
                if matches!(
                    self.current().kind,
                    TokenKind::RBrace | TokenKind::RParen | TokenKind::Component | TokenKind::Eof
                ) {
                    break;
                }
                self.bump();
                continue;
            };
            if self.expect(&TokenKind::Eq, "'='").is_none() {
                if matches!(
                    self.current().kind,
                    TokenKind::RBrace | TokenKind::RParen | TokenKind::Component | TokenKind::Eof
                ) {
                    break;
                }
                if self.pos == before_pos {
                    self.bump();
                }
                continue;
            }
            if let Some((value, val_h, val_outer)) = self.parse_expr() {
                if val_h + 1 > self.max_depth {
                    self.parse_diagnostics.push(Diagnostic::coded(
                        "syntax.depth",
                        format!("expression depth exceeds maximum ({})", self.max_depth),
                        target_span.merge(val_outer),
                    ));
                } else {
                    max_child_h = max_child_h.max(val_h);
                    stmts.push(AssignStmt {
                        target,
                        target_span,
                        value,
                        span: target_span.merge(val_outer),
                    });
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
            if matches!(self.current().kind, TokenKind::Comma) {
                self.bump();
            }
        }
        let close_span = self
            .expect(&TokenKind::RBrace, "'}'")
            .unwrap_or_else(|| self.prev_span());
        self.depth -= 1;
        let span = open_span.merge(close_span);
        Some((
            Expr::new(ExprKind::ActionBlock(stmts), span),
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
        assert_eq!(comp.view[0].tag, "Column");
        assert_eq!(comp.view[0].children.len(), 2);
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
        assert_eq!(out.document.components[0].view[0].tag, "Text");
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
        assert_eq!(v2.document.components[0].view[0].tag, "Text");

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
        assert_eq!(two.document.components[0].view[0].tag, "Text");
        assert_eq!(two.document.components[1].name, "B");
        assert_eq!(
            two.document.components[1].view_state,
            ViewBlockState::Present
        );
        assert_eq!(two.document.components[1].view.len(), 1);
        assert_eq!(two.document.components[1].view[0].tag, "Text");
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
        assert_eq!(out_deep.document.components[1].view[0].tag, "Text");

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
                    | ExprKind::Error => heights.push(1),
                    ExprKind::Binary { lhs, rhs, .. } => {
                        stack.push(Task::Finish(2));
                        stack.push(Task::Enter(rhs));
                        stack.push(Task::Enter(lhs));
                    }
                    ExprKind::ActionBlock(stmts) => {
                        if stmts.is_empty() {
                            heights.push(1);
                        } else {
                            stack.push(Task::Finish(stmts.len()));
                            for stmt in stmts.iter().rev() {
                                stack.push(Task::Enter(&stmt.value));
                            }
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
        let ok_expr = &out_ok.document.components[0].view[0].named_args[0].value;
        assert_eq!(iterative_expr_height(ok_expr), 2);

        let tall_act =
            "component A { state n: int = 0 view { Button(\"x\", on_click: { n = n + 1 }) } }";
        let out_tall = parse_with_max_depth(tall_act, 2);
        assert!(out_tall
            .diagnostics
            .iter()
            .any(|d| d.message.contains("expression depth exceeds maximum")));
        let tall_expr = &out_tall.document.components[0].view[0].named_args[0].value;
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
}
