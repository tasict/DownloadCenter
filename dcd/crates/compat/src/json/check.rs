//! Whether a text is JSON. Done before anything of it is used, and without
//! recursion: the depth is up to the sender.

use std::fmt;

use crate::text::lossy;

/// Lists and objects within each other.
const MAX_DEPTH: usize = 10_000;

/// Why a text is not JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyntaxError {
    /// The text ends too early, or is empty.
    End,
    /// More than 10,000 lists and objects within each other.
    Depth,
    /// A character that cannot be where it is, and where that is.
    Character(char, &'static str),
    /// A character that does not go on with `true`, `false` or `null`: the
    /// character, the word, and the character it should be.
    Word(char, &'static str, char),
    /// A backslash followed by something else than an escape.
    Escape(String),
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SyntaxError::End => f.write_str("unexpected end of JSON input"),
            SyntaxError::Depth => f.write_str("exceeded max depth"),
            SyntaxError::Character(c, place) => {
                write!(f, "invalid character {} {place}", Quoted(*c))
            }
            SyntaxError::Word(c, word, expected) => write!(
                f,
                "invalid character {} in literal {word} (expecting {})",
                Quoted(*c),
                Quoted(*expected)
            ),
            SyntaxError::Escape(text) => write!(f, "invalid escape sequence `{text}` in string"),
        }
    }
}

impl std::error::Error for SyntaxError {}

/// A character in single quotes, escaped when it could not be seen.
struct Quoted(char);

impl fmt::Display for Quoted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let code = u32::from(self.0);
        match self.0 {
            '"' => f.write_str("'\"'"),
            '\t' | '\n' | '\r' => write!(f, "{:?}", self.0),
            '\0'..='\x1f' | '\x7f' => write!(f, "'\\x{code:02x}'"),
            '\u{80}'..='\u{ffff}' if !self.0.is_alphanumeric() => write!(f, "'\\u{code:04x}'"),
            _ => write!(f, "{:?}", self.0),
        }
    }
}

/// Checks that the text is one JSON value with nothing behind it.
pub(super) fn check(text: &[u8]) -> Result<(), SyntaxError> {
    let mut scan = Scan { text, at: 0 };
    // What is open: true for an object
    let mut open: Vec<bool> = Vec::new();
    loop {
        // A value is due
        match scan.next()? {
            opening @ (b'{' | b'[') => {
                if open.len() == MAX_DEPTH {
                    return Err(SyntaxError::Depth);
                }
                scan.at += 1;
                let object = opening == b'{';
                if scan.next()? == if object { b'}' } else { b']' } {
                    scan.at += 1;
                } else {
                    open.push(object);
                    if object {
                        scan.name()?;
                    }
                    continue;
                }
            }
            b'"' => scan.string()?,
            b'-' | b'0'..=b'9' => scan.number()?,
            b't' => scan.word("true")?,
            b'f' => scan.word("false")?,
            b'n' => scan.word("null")?,
            _ => return Err(scan.wrong("looking for beginning of value")),
        }
        // Behind a value: close what ends here, up to the next value
        loop {
            let Some(object) = open.last() else {
                scan.space();
                return match scan.peek() {
                    None => Ok(()),
                    Some(_) => Err(scan.wrong("after top-level value")),
                };
            };
            let next = scan.next()?;
            match (next, object) {
                (b',', true) => {
                    scan.at += 1;
                    scan.next()?;
                    scan.name()?;
                    break;
                }
                (b',', false) => {
                    scan.at += 1;
                    break;
                }
                (b'}', true) | (b']', false) => {
                    scan.at += 1;
                    open.pop();
                }
                (_, true) => return Err(scan.wrong("after object key:value pair")),
                (_, false) => return Err(scan.wrong("after array element")),
            }
        }
    }
}

struct Scan<'a> {
    text: &'a [u8],
    at: usize,
}

impl Scan<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.at += 1;
        }
    }

    /// The next byte that is not white space.
    fn next(&mut self) -> Result<u8, SyntaxError> {
        self.space();
        self.peek().ok_or(SyntaxError::End)
    }

    /// The character here is wrong; the end of the text is a different error.
    fn wrong(&self, place: &'static str) -> SyntaxError {
        let rest = self.text.get(self.at..).unwrap_or_default();
        // One character is at most four bytes
        let near = &rest[..rest.len().min(4)];
        match lossy(near).chars().next() {
            Some(c) => SyntaxError::Character(c, place),
            None => SyntaxError::End,
        }
    }

    /// The name of a member and the colon behind it.
    fn name(&mut self) -> Result<(), SyntaxError> {
        if self.peek() != Some(b'"') {
            return Err(self.wrong("looking for beginning of object key string"));
        }
        self.string()?;
        if self.next()? != b':' {
            return Err(self.wrong("after object key"));
        }
        self.at += 1;
        Ok(())
    }

    fn string(&mut self) -> Result<(), SyntaxError> {
        self.at += 1;
        loop {
            match self.peek().ok_or(SyntaxError::End)? {
                b'"' => {
                    self.at += 1;
                    return Ok(());
                }
                b'\\' => self.escape()?,
                0..=0x1f => return Err(self.wrong("in string")),
                _ => self.at += 1,
            }
        }
    }

    fn escape(&mut self) -> Result<(), SyntaxError> {
        let rest = &self.text[self.at..];
        let length = match rest.get(1).ok_or(SyntaxError::End)? {
            b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => 2,
            b'u' => {
                let digits = rest[2..].iter().take(4);
                match digits.take_while(|c| c.is_ascii_hexdigit()).count() {
                    4 => 6,
                    n if n + 2 == rest.len() => return Err(SyntaxError::End),
                    _ => return Err(escape_error(rest, 6)),
                }
            }
            _ => return Err(escape_error(rest, 2)),
        };
        self.at += length;
        Ok(())
    }

    fn number(&mut self) -> Result<(), SyntaxError> {
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        if self.peek() == Some(b'0') {
            self.at += 1;
        } else {
            self.digits()?;
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            self.digits()?;
        }
        Ok(())
    }

    fn digits(&mut self) -> Result<(), SyntaxError> {
        if !self.peek().ok_or(SyntaxError::End)?.is_ascii_digit() {
            return Err(self.wrong("in numeric literal"));
        }
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        Ok(())
    }

    fn word(&mut self, word: &'static str) -> Result<(), SyntaxError> {
        for expected in word.chars() {
            match self.wrong("") {
                SyntaxError::Character(c, _) if c == expected => self.at += 1,
                SyntaxError::Character(c, _) => return Err(SyntaxError::Word(c, word, expected)),
                end => return Err(end),
            }
        }
        Ok(())
    }
}

fn escape_error(rest: &[u8], length: usize) -> SyntaxError {
    let wrong = &rest[..rest.len().min(length)];
    SyntaxError::Escape(lossy(wrong).into_owned())
}
