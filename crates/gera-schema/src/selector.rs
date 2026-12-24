use std::fmt;

use thiserror::Error;

/// Abstract syntax tree of a Gera semantic entity selector.
///
/// Supported grammar:
/// - `@name` — exact entity name
/// - `tag:<tag>` — entities having a tag
/// - `has:<component>` — entities having a component
/// - `near(<selector>, <radius>)` — entities within Euclidean `radius > 0` of any entity matching `<selector>`
/// - `not <expr>`, `<expr> and <expr>`, `<expr> or <expr>`, `(<expr>)`
#[derive(Debug, Clone, PartialEq)]
pub enum Selector {
    Name(String),
    Tag(String),
    Has(String),
    Near { target: Box<Selector>, radius: f32 },
    Not(Box<Selector>),
    And(Box<Selector>, Box<Selector>),
    Or(Box<Selector>, Box<Selector>),
}

#[derive(Debug, Clone, PartialEq, Error)]
pub enum SelectorError {
    #[error("empty selector")]
    Empty,
    #[error("unexpected token '{found}' at byte {pos}: expected {expected}")]
    UnexpectedToken {
        pos: usize,
        found: String,
        expected: &'static str,
    },
    #[error("unexpected end of selector at byte {pos}: expected {expected}")]
    UnexpectedEof { pos: usize, expected: &'static str },
    #[error("invalid identifier '{ident}' at byte {pos}")]
    InvalidIdentifier { pos: usize, ident: String },
    #[error("invalid radius '{raw}' at byte {pos}: must be a finite number > 0")]
    InvalidRadius { pos: usize, raw: String },
}

impl Selector {
    /// Parse a selector string into its AST.
    pub fn parse(input: &str) -> Result<Self, SelectorError> {
        let tokens = tokenize(input)?;
        if tokens.is_empty() {
            return Err(SelectorError::Empty);
        }
        let mut parser = Parser { tokens, index: 0 };
        let expr = parser.parse_or()?;
        if let Some(tok) = parser.peek() {
            return Err(SelectorError::UnexpectedToken {
                pos: tok.pos,
                found: tok.kind.describe(),
                expected: "end of selector",
            });
        }
        Ok(expr)
    }

    /// Collect all `@name` references appearing anywhere inside this selector.
    pub fn referenced_names(&self) -> Vec<&str> {
        let mut out = Vec::new();
        self.collect_names(&mut out);
        out
    }

    fn collect_names<'a>(&'a self, out: &mut Vec<&'a str>) {
        match self {
            Self::Name(n) => out.push(n.as_str()),
            Self::Tag(_) | Self::Has(_) => {}
            Self::Near { target, .. } | Self::Not(target) => target.collect_names(out),
            Self::And(lhs, rhs) | Self::Or(lhs, rhs) => {
                lhs.collect_names(out);
                rhs.collect_names(out);
            }
        }
    }
}

impl fmt::Display for Selector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name(n) => write!(f, "@{n}"),
            Self::Tag(t) => write!(f, "tag:{t}"),
            Self::Has(c) => write!(f, "has:{c}"),
            Self::Near { target, radius } => write!(f, "near({target}, {radius})"),
            Self::Not(inner) => match inner.as_ref() {
                Self::And(_, _) | Self::Or(_, _) => write!(f, "not ({inner})"),
                _ => write!(f, "not {inner}"),
            },
            Self::And(lhs, rhs) => {
                format_child(f, lhs, matches!(lhs.as_ref(), Self::Or(_, _)))?;
                f.write_str(" and ")?;
                format_child(f, rhs, matches!(rhs.as_ref(), Self::Or(_, _)))
            }
            Self::Or(lhs, rhs) => write!(f, "{lhs} or {rhs}"),
        }
    }
}

fn format_child(f: &mut fmt::Formatter<'_>, child: &Selector, parens: bool) -> fmt::Result {
    if parens {
        write!(f, "({child})")
    } else {
        write!(f, "{child}")
    }
}

/// Validate a Gera entity/tag/component identifier: `[A-Za-z0-9_-]+`.
pub fn is_valid_ident(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[derive(Debug, Clone, PartialEq)]
struct Token {
    pos: usize,
    kind: TokenKind,
}

#[derive(Debug, Clone, PartialEq)]
enum TokenKind {
    LParen,
    RParen,
    Comma,
    At,
    Colon,
    Word(String),
}

impl TokenKind {
    fn describe(&self) -> String {
        match self {
            Self::LParen => "(".to_owned(),
            Self::RParen => ")".to_owned(),
            Self::Comma => ",".to_owned(),
            Self::At => "@".to_owned(),
            Self::Colon => ":".to_owned(),
            Self::Word(w) => w.clone(),
        }
    }
}

fn tokenize(input: &str) -> Result<Vec<Token>, SelectorError> {
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut tokens = Vec::new();

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let pos = i;
        match b {
            b'(' => {
                tokens.push(Token {
                    pos,
                    kind: TokenKind::LParen,
                });
                i += 1;
            }
            b')' => {
                tokens.push(Token {
                    pos,
                    kind: TokenKind::RParen,
                });
                i += 1;
            }
            b',' => {
                tokens.push(Token {
                    pos,
                    kind: TokenKind::Comma,
                });
                i += 1;
            }
            b'@' => {
                tokens.push(Token {
                    pos,
                    kind: TokenKind::At,
                });
                i += 1;
            }
            b':' => {
                tokens.push(Token {
                    pos,
                    kind: TokenKind::Colon,
                });
                i += 1;
            }
            _ if is_word_byte(b) => {
                let start = i;
                while i < bytes.len() && is_word_byte(bytes[i]) {
                    i += 1;
                }
                let word = input[start..i].to_owned();
                tokens.push(Token {
                    pos,
                    kind: TokenKind::Word(word),
                });
            }
            _ => {
                let ch = input[i..]
                    .chars()
                    .next()
                    .map_or_else(String::new, |c| c.to_string());
                return Err(SelectorError::UnexpectedToken {
                    pos,
                    found: ch,
                    expected: "selector token",
                });
            }
        }
    }

    Ok(tokens)
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.'
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.index)
    }

    fn next(&mut self) -> Option<Token> {
        if self.index < self.tokens.len() {
            let tok = self.tokens[self.index].clone();
            self.index += 1;
            Some(tok)
        } else {
            None
        }
    }

    fn eof_pos(&self) -> usize {
        self.tokens
            .last()
            .map_or(0, |t| t.pos + t.kind.describe().len())
    }

    fn parse_or(&mut self) -> Result<Selector, SelectorError> {
        let mut lhs = self.parse_and()?;
        while matches!(self.peek(), Some(Token { kind: TokenKind::Word(w), .. }) if w == "or") {
            self.next();
            let rhs = self.parse_and()?;
            lhs = Selector::Or(Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> Result<Selector, SelectorError> {
        let mut lhs = self.parse_not()?;
        while matches!(self.peek(), Some(Token { kind: TokenKind::Word(w), .. }) if w == "and") {
            self.next();
            let rhs = self.parse_not()?;
            lhs = Selector::And(Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_not(&mut self) -> Result<Selector, SelectorError> {
        if matches!(self.peek(), Some(Token { kind: TokenKind::Word(w), .. }) if w == "not") {
            self.next();
            let inner = self.parse_not()?;
            return Ok(Selector::Not(Box::new(inner)));
        }
        self.parse_atom()
    }

    fn parse_atom(&mut self) -> Result<Selector, SelectorError> {
        let Some(tok) = self.next() else {
            return Err(SelectorError::UnexpectedEof {
                pos: self.eof_pos(),
                expected: "selector atom (@name, tag:..., has:..., near(...), or '(')",
            });
        };

        match tok.kind {
            TokenKind::LParen => {
                let inner = self.parse_or()?;
                match self.next() {
                    Some(Token {
                        kind: TokenKind::RParen,
                        ..
                    }) => Ok(inner),
                    Some(other) => Err(SelectorError::UnexpectedToken {
                        pos: other.pos,
                        found: other.kind.describe(),
                        expected: "')'",
                    }),
                    None => Err(SelectorError::UnexpectedEof {
                        pos: self.eof_pos(),
                        expected: "')'",
                    }),
                }
            }
            TokenKind::At => {
                let ident = self.expect_ident()?;
                Ok(Selector::Name(ident))
            }
            TokenKind::Word(w) if w == "tag" => {
                self.expect_colon()?;
                let tag = self.expect_ident()?;
                Ok(Selector::Tag(tag))
            }
            TokenKind::Word(w) if w == "has" => {
                self.expect_colon()?;
                let comp = self.expect_ident()?;
                Ok(Selector::Has(comp))
            }
            TokenKind::Word(w) if w == "near" => {
                self.expect_lparen()?;
                let target = self.parse_or()?;
                self.expect_comma()?;
                let radius = self.expect_positive_f32()?;
                self.expect_rparen()?;
                Ok(Selector::Near {
                    target: Box::new(target),
                    radius,
                })
            }
            other => Err(SelectorError::UnexpectedToken {
                pos: tok.pos,
                found: other.describe(),
                expected: "selector atom (@name, tag:..., has:..., near(...), or '(')",
            }),
        }
    }

    fn expect_ident(&mut self) -> Result<String, SelectorError> {
        match self.next() {
            Some(Token {
                pos,
                kind: TokenKind::Word(w),
            }) => {
                if is_valid_ident(&w) {
                    Ok(w)
                } else {
                    Err(SelectorError::InvalidIdentifier { pos, ident: w })
                }
            }
            Some(other) => Err(SelectorError::UnexpectedToken {
                pos: other.pos,
                found: other.kind.describe(),
                expected: "identifier",
            }),
            None => Err(SelectorError::UnexpectedEof {
                pos: self.eof_pos(),
                expected: "identifier",
            }),
        }
    }

    fn expect_colon(&mut self) -> Result<(), SelectorError> {
        match self.next() {
            Some(Token {
                kind: TokenKind::Colon,
                ..
            }) => Ok(()),
            Some(other) => Err(SelectorError::UnexpectedToken {
                pos: other.pos,
                found: other.kind.describe(),
                expected: "':'",
            }),
            None => Err(SelectorError::UnexpectedEof {
                pos: self.eof_pos(),
                expected: "':'",
            }),
        }
    }

    fn expect_lparen(&mut self) -> Result<(), SelectorError> {
        match self.next() {
            Some(Token {
                kind: TokenKind::LParen,
                ..
            }) => Ok(()),
            Some(other) => Err(SelectorError::UnexpectedToken {
                pos: other.pos,
                found: other.kind.describe(),
                expected: "'('",
            }),
            None => Err(SelectorError::UnexpectedEof {
                pos: self.eof_pos(),
                expected: "'('",
            }),
        }
    }

    fn expect_rparen(&mut self) -> Result<(), SelectorError> {
        match self.next() {
            Some(Token {
                kind: TokenKind::RParen,
                ..
            }) => Ok(()),
            Some(other) => Err(SelectorError::UnexpectedToken {
                pos: other.pos,
                found: other.kind.describe(),
                expected: "')'",
            }),
            None => Err(SelectorError::UnexpectedEof {
                pos: self.eof_pos(),
                expected: "')'",
            }),
        }
    }

    fn expect_comma(&mut self) -> Result<(), SelectorError> {
        match self.next() {
            Some(Token {
                kind: TokenKind::Comma,
                ..
            }) => Ok(()),
            Some(other) => Err(SelectorError::UnexpectedToken {
                pos: other.pos,
                found: other.kind.describe(),
                expected: "','",
            }),
            None => Err(SelectorError::UnexpectedEof {
                pos: self.eof_pos(),
                expected: "','",
            }),
        }
    }

    fn expect_positive_f32(&mut self) -> Result<f32, SelectorError> {
        match self.next() {
            Some(Token {
                pos,
                kind: TokenKind::Word(raw),
            }) => {
                let parsed = raw
                    .parse::<f32>()
                    .map_err(|_| SelectorError::InvalidRadius {
                        pos,
                        raw: raw.clone(),
                    })?;
                if parsed.is_finite() && parsed > 0.0 {
                    Ok(parsed)
                } else {
                    Err(SelectorError::InvalidRadius { pos, raw })
                }
            }
            Some(other) => Err(SelectorError::UnexpectedToken {
                pos: other.pos,
                found: other.kind.describe(),
                expected: "positive radius number",
            }),
            None => Err(SelectorError::UnexpectedEof {
                pos: self.eof_pos(),
                expected: "positive radius number",
            }),
        }
    }
}
