use crate::ast::EscapeSpan;
use crate::{Diagnostic, Rgba8, Span, StringLiteral, StringSourceMap};

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    Component,
    Prop,
    State,
    Derived,
    View,
    If,
    Else,
    For,
    In,
    None,
    Some,
    Ident(String),
    StringLit(StringLiteral),
    InvalidImportPath,
    InvalidNumber,
    InvalidChar,
    IntLit(i64),
    FloatLit(f64),
    BoolLit(bool),
    ColorLit(Rgba8),
    Dot,
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Pipe,
    Colon,
    Comma,
    Eq,
    EqEq,
    BangEq,
    Bang,
    Lt,
    Le,
    Gt,
    Ge,
    AndAnd,
    OrOr,
    Plus,
    Minus,
    Star,
    Slash,
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

pub struct Lexer<'a> {
    src: &'a str,
    pos: usize,
    pub diagnostics: Vec<Diagnostic>,
}

impl<'a> Lexer<'a> {
    pub fn new(src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            diagnostics: Vec::new(),
        }
    }

    pub fn tokenize(mut self) -> (Vec<Token>, Vec<Diagnostic>) {
        let mut tokens = Vec::new();
        let mut broken_path: Option<(usize, usize)> = None;
        loop {
            self.skip_whitespace_and_comments();
            let start = self.pos;
            let Some(ch) = self.peek_char() else {
                tokens.push(Token {
                    kind: TokenKind::Eof,
                    span: Span::new(start, start),
                });
                break;
            };

            let kind = match ch {
                '#' => self.lex_color(),
                '.' => {
                    self.bump();
                    TokenKind::Dot
                }
                '{' => {
                    self.bump();
                    TokenKind::LBrace
                }
                '}' => {
                    self.bump();
                    TokenKind::RBrace
                }
                '(' => {
                    self.bump();
                    TokenKind::LParen
                }
                ')' => {
                    self.bump();
                    TokenKind::RParen
                }
                '[' => {
                    self.bump();
                    TokenKind::LBracket
                }
                ']' => {
                    self.bump();
                    TokenKind::RBracket
                }
                ':' => {
                    self.bump();
                    TokenKind::Colon
                }
                ',' => {
                    self.bump();
                    TokenKind::Comma
                }
                // Two-character operators win over their one-character prefixes.
                '=' => {
                    self.bump();
                    if self.eat('=') {
                        TokenKind::EqEq
                    } else {
                        TokenKind::Eq
                    }
                }
                '!' => {
                    self.bump();
                    if self.eat('=') {
                        TokenKind::BangEq
                    } else {
                        TokenKind::Bang
                    }
                }
                '<' => {
                    self.bump();
                    if self.eat('=') {
                        TokenKind::Le
                    } else {
                        TokenKind::Lt
                    }
                }
                '>' => {
                    self.bump();
                    if self.eat('=') {
                        TokenKind::Ge
                    } else {
                        TokenKind::Gt
                    }
                }
                // A lone `&` falls through to `syntax.character`.
                '&' if self.src[self.pos..].starts_with("&&") => {
                    self.bump();
                    self.bump();
                    TokenKind::AndAnd
                }
                '|' if self.src[self.pos..].starts_with("||") => {
                    self.bump();
                    self.bump();
                    TokenKind::OrOr
                }
                '|' => {
                    self.bump();
                    TokenKind::Pipe
                }
                '+' => {
                    self.bump();
                    TokenKind::Plus
                }
                '-' => {
                    self.bump();
                    TokenKind::Minus
                }
                '*' => {
                    self.bump();
                    TokenKind::Star
                }
                '/' => {
                    self.bump();
                    TokenKind::Slash
                }
                '"' => {
                    // Import paths have literal separators, even before the closing quote.
                    let path = matches!(tokens.last().map(|t| &t.kind), Some(TokenKind::Ident(s)) if s == "import");
                    if path {
                        let kind = self.lex_import_path();
                        broken_path = (kind == TokenKind::InvalidImportPath
                            && matches!(self.peek_char(), Some('\r' | '\n')))
                        .then_some((tokens.len(), self.diagnostics.len()));
                        kind
                    } else if let Some((index, diagnostic_count)) = broken_path.take() {
                        // Fold a continuation and its misplaced closing quote into the bad token.
                        self.bump();
                        tokens.truncate(index + 1);
                        tokens[index].span.end = self.pos;
                        self.diagnostics.truncate(diagnostic_count);
                        continue;
                    } else {
                        self.lex_string()
                    }
                }
                c if c.is_ascii_digit() => self.lex_number(),
                c if is_ident_start(c) => self.lex_ident_or_keyword(),
                other => {
                    self.bump();
                    self.diagnostics.push(Diagnostic::coded(
                        "syntax.character",
                        format!("unexpected character '{other}'"),
                        Span::new(start, self.pos),
                    ));
                    TokenKind::InvalidChar
                }
            };

            // A new style, record or component declaration ends any recovery from the preceding import.
            if broken_path.is_some() && kind == TokenKind::LBrace {
                if let [.., declaration, name] = tokens.as_slice() {
                    let starts_declaration = declaration.kind == TokenKind::Component
                        || matches!(&declaration.kind, TokenKind::Ident(word) if word == "style" || word == "record");
                    if starts_declaration && matches!(name.kind, TokenKind::Ident(_)) {
                        broken_path = None;
                    }
                }
            }
            tokens.push(Token {
                kind,
                span: Span::new(start, self.pos),
            });
        }
        (tokens, self.diagnostics)
    }

    fn peek_char(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek_char()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn eat(&mut self, expected: char) -> bool {
        let matched = self.peek_char() == Some(expected);
        if matched {
            self.bump();
        }
        matched
    }

    fn skip_whitespace_and_comments(&mut self) {
        loop {
            while let Some(c) = self.peek_char() {
                if c.is_whitespace() {
                    self.bump();
                } else {
                    break;
                }
            }
            if self.src[self.pos..].starts_with("//") {
                while let Some(c) = self.bump() {
                    if c == '\n' {
                        break;
                    }
                }
            } else {
                break;
            }
        }
    }

    fn lex_import_path(&mut self) -> TokenKind {
        let start = self.pos;
        self.bump(); // opening '"'
        let contents = self.pos;
        let rest = &self.src[contents..];
        self.pos += rest.find(['"', '\r', '\n']).unwrap_or(rest.len());
        let end = self.pos;
        if self.peek_char() == Some('"') {
            self.bump();
            TokenKind::StringLit(StringLiteral::from_source(
                self.src[contents..end].into(),
                StringSourceMap::new(contents, Vec::new()),
            ))
        } else {
            self.diagnostics.push(Diagnostic::coded(
                "syntax.import_path",
                "unterminated import path",
                Span::new(start, end),
            ));
            TokenKind::InvalidImportPath
        }
    }

    fn lex_string(&mut self) -> TokenKind {
        let start = self.pos;
        self.bump(); // opening '"'
        let content_start = self.pos;
        let mut value = String::new();
        let mut escapes = Vec::new();
        while let Some(ch) = self.peek_char() {
            let ch_start = self.pos;
            self.bump();
            match ch {
                '"' => {
                    return TokenKind::StringLit(StringLiteral::from_source(
                        value,
                        StringSourceMap::new(content_start, escapes),
                    ));
                }
                '\\' => {
                    if let Some(escaped) = self.bump() {
                        let dec_start = value.len();
                        let decoded = match escaped {
                            'n' => '\n',
                            't' => '\t',
                            '"' => '"',
                            '\\' => '\\',
                            other => other,
                        };
                        value.push(decoded);
                        escapes.push(EscapeSpan {
                            dec_start,
                            dec_end: value.len(),
                            src_start: ch_start,
                            src_end: self.pos,
                        });
                    }
                }
                other => value.push(other),
            }
        }
        self.diagnostics.push(Diagnostic::coded(
            "syntax.string",
            "unterminated string literal",
            Span::new(start, self.pos),
        ));
        TokenKind::StringLit(StringLiteral::from_source(
            value,
            StringSourceMap::new(content_start, escapes),
        ))
    }

    fn lex_number(&mut self) -> TokenKind {
        let start = self.pos;
        let mut has_dot = false;
        while let Some(ch) = self.peek_char() {
            if ch.is_ascii_digit() {
                self.bump();
            } else if ch == '.' && !has_dot {
                has_dot = true;
                self.bump();
            } else {
                break;
            }
        }
        let text = &self.src[start..self.pos];
        let span = Span::new(start, self.pos);
        if has_dot {
            match text.parse::<f64>() {
                Ok(v) if v.is_finite() => TokenKind::FloatLit(v),
                _ => {
                    self.diagnostics.push(Diagnostic::coded(
                        "syntax.number",
                        format!("invalid or out-of-range float literal `{text}`"),
                        span,
                    ));
                    TokenKind::InvalidNumber
                }
            }
        } else {
            match text.parse::<i64>() {
                Ok(v) => TokenKind::IntLit(v),
                Err(_) => {
                    self.diagnostics.push(Diagnostic::coded(
                        "syntax.number",
                        format!("integer literal `{text}` is out of range for i64"),
                        span,
                    ));
                    TokenKind::InvalidNumber
                }
            }
        }
    }

    fn lex_color(&mut self) -> TokenKind {
        let start = self.pos;
        self.bump();
        while self
            .peek_char()
            .is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
        {
            self.bump();
        }
        let digits = &self.src.as_bytes()[start + 1..self.pos];
        let mut rgba = [255; 4];
        let error = if !digits.iter().all(u8::is_ascii_hexdigit) {
            Some("invalid hexadecimal digit in color literal")
        } else if !matches!(digits.len(), 3 | 6 | 8) {
            Some("color literal expects 3, 6 or 8 hexadecimal digits")
        } else {
            let nibble = |b: u8| {
                if b.is_ascii_digit() {
                    b - b'0'
                } else {
                    b.to_ascii_lowercase() - b'a' + 10
                }
            };
            let width = if digits.len() == 3 { 1 } else { 2 };
            for (channel, chunk) in rgba.iter_mut().zip(digits.chunks_exact(width)) {
                *channel = nibble(chunk[0]) * 16 + nibble(chunk[width - 1]);
            }
            None
        };
        if let Some(message) = error {
            self.diagnostics.push(Diagnostic::coded(
                "syntax.color",
                message,
                Span::new(start, self.pos),
            ));
        }
        TokenKind::ColorLit(Rgba8(rgba))
    }

    fn lex_ident_or_keyword(&mut self) -> TokenKind {
        let start = self.pos;
        while let Some(ch) = self.peek_char() {
            if is_ident_continue(ch) {
                self.bump();
            } else {
                break;
            }
        }
        match &self.src[start..self.pos] {
            "component" => TokenKind::Component,
            "prop" => TokenKind::Prop,
            "state" => TokenKind::State,
            "derived" => TokenKind::Derived,
            "view" => TokenKind::View,
            "if" => TokenKind::If,
            "else" => TokenKind::Else,
            "for" => TokenKind::For,
            "in" => TokenKind::In,
            "none" => TokenKind::None,
            "some" => TokenKind::Some,
            "true" => TokenKind::BoolLit(true),
            "false" => TokenKind::BoolLit(false),
            ident => TokenKind::Ident(ident.to_string()),
        }
    }
}

fn is_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_'
}

fn is_ident_continue(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}
