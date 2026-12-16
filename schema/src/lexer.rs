use crate::{Diagnostic, Span};

#[derive(Debug, Clone)]
pub(crate) struct Token {
    pub text: String,
    pub span: Span,
}

pub(crate) fn lex(source: &str) -> Result<Vec<Token>, Diagnostic> {
    lex_source(source, 0)
}

pub(crate) fn lex_source(source: &str, source_id: usize) -> Result<Vec<Token>, Diagnostic> {
    let mut cursor = Cursor {
        source,
        span: Span {
            source: source_id,
            offset: 0,
            line: 1,
            column: 1,
        },
    };
    let mut tokens = Vec::new();
    while let Some(c) = cursor.peek() {
        if c.is_whitespace() {
            cursor.advance();
            continue;
        }
        if cursor.rest().starts_with("//") {
            while cursor.peek().is_some_and(|c| c != '\n') {
                cursor.advance();
            }
            continue;
        }
        if cursor.rest().starts_with("/*") {
            let start = cursor.span;
            cursor.advance();
            cursor.advance();
            let mut depth = 1;
            while depth > 0 {
                if cursor.peek().is_none() {
                    return Err(Diagnostic::new(start, "unterminated block comment"));
                }
                if cursor.rest().starts_with("/*") {
                    depth += 1;
                    cursor.advance();
                    cursor.advance();
                } else if cursor.rest().starts_with("*/") {
                    depth -= 1;
                    cursor.advance();
                    cursor.advance();
                } else {
                    cursor.advance();
                }
            }
            continue;
        }
        let start = cursor.span;
        if cursor.rest().starts_with("->") {
            cursor.advance();
            cursor.advance();
        } else if c.is_ascii_alphanumeric() || c == '_' {
            while let Some(next) = cursor.peek() {
                if !(next.is_ascii_alphanumeric() || next == '_' || next == '-')
                    || cursor.rest().starts_with("->")
                {
                    break;
                }
                cursor.advance();
            }
        } else if "{}()<>:;,.=@/+".contains(c) {
            cursor.advance();
        } else {
            return Err(Diagnostic::new(
                start,
                format!("unexpected character {c:?}"),
            ));
        }
        tokens.push(Token {
            text: source[start.offset..cursor.span.offset].to_owned(),
            span: start,
        });
    }
    tokens.push(Token {
        text: String::new(),
        span: cursor.span,
    });
    Ok(tokens)
}

struct Cursor<'a> {
    source: &'a str,
    span: Span,
}

impl Cursor<'_> {
    fn rest(&self) -> &str {
        &self.source[self.span.offset..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn advance(&mut self) {
        if let Some(c) = self.peek() {
            self.span.offset += c.len_utf8();
            if c == '\n' {
                self.span.line += 1;
                self.span.column = 1;
            } else {
                self.span.column += 1;
            }
        }
    }
}
