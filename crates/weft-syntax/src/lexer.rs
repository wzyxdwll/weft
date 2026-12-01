use crate::{Diagnostic, Span};

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    Component,
    Prop,
    State,
    Derived,
    View,
    Ident(String),
    StringLit(String),
    IntLit(i64),
    FloatLit(f64),
    BoolLit(bool),
    LBrace,
    RBrace,
    LParen,
    RParen,
    Colon,
    Comma,
    Eq,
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
                ':' => {
                    self.bump();
                    TokenKind::Colon
                }
                ',' => {
                    self.bump();
                    TokenKind::Comma
                }
                '=' => {
                    self.bump();
                    TokenKind::Eq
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
                '"' => self.lex_string(),
                c if c.is_ascii_digit() => self.lex_number(),
                c if is_ident_start(c) => self.lex_ident_or_keyword(),
                other => {
                    self.bump();
                    self.diagnostics.push(Diagnostic::new(
                        format!("unexpected character '{other}'"),
                        Span::new(start, self.pos),
                    ));
                    continue;
                }
            };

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

    fn lex_string(&mut self) -> TokenKind {
        let start = self.pos;
        self.bump(); // opening '"'
        let mut value = String::new();
        while let Some(ch) = self.bump() {
            match ch {
                '"' => return TokenKind::StringLit(value),
                '\\' => {
                    if let Some(escaped) = self.bump() {
                        match escaped {
                            'n' => value.push('\n'),
                            't' => value.push('\t'),
                            '"' => value.push('"'),
                            '\\' => value.push('\\'),
                            other => value.push(other),
                        }
                    }
                }
                other => value.push(other),
            }
        }
        self.diagnostics.push(Diagnostic::new(
            "unterminated string literal",
            Span::new(start, self.pos),
        ));
        TokenKind::StringLit(value)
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
                    self.diagnostics.push(Diagnostic::new(
                        format!("invalid or out-of-range float literal `{text}`"),
                        span,
                    ));
                    TokenKind::FloatLit(0.0)
                }
            }
        } else {
            match text.parse::<i64>() {
                Ok(v) => TokenKind::IntLit(v),
                Err(_) => {
                    self.diagnostics.push(Diagnostic::new(
                        format!("integer literal `{text}` is out of range for i64"),
                        span,
                    ));
                    TokenKind::IntLit(0)
                }
            }
        }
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
