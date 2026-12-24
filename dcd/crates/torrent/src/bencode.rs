//! Bencoding, read in place: a text is checked once as a whole, and then
//! walked for what is needed. Nothing here recurses or keeps a value.

/// Lists and dictionaries within each other, and the value inside them.
const MAX_DEPTH: usize = 64;

/// What may follow in the container that is open.
#[derive(Clone, Copy)]
enum Due {
    Entry,
    Key,
    Value,
}

/// Checks the value at the start of the text; returns where it ends. The keys
/// of a dictionary have to be strings, but their order does not matter.
pub fn check(text: &[u8]) -> Option<usize> {
    let mut open = [Due::Entry; MAX_DEPTH];
    let mut depth = 0usize;
    let mut at = 0;
    loop {
        let c = *text.get(at)?;
        let due = depth.checked_sub(1).map(|top| open[top]);
        if c == b'e' {
            if !matches!(due, Some(Due::Entry | Due::Key)) {
                return None;
            }
            depth -= 1;
            at += 1;
        } else if depth == MAX_DEPTH || matches!(due, Some(Due::Key)) && !c.is_ascii_digit() {
            return None;
        } else {
            match c {
                b'l' | b'd' => {
                    open[depth] = if c == b'l' { Due::Entry } else { Due::Key };
                    depth += 1;
                    at += 1;
                    continue;
                }
                b'i' => {
                    let digits = &text[at + 1..];
                    let length = digits.iter().position(|c| *c == b'e')?;
                    number(&digits[..length])?;
                    at += length + 2;
                }
                b'0'..=b'9' => at = string(text, at)?.1,
                _ => return None,
            }
        }
        // A value ends here
        let Some(top) = depth.checked_sub(1) else {
            return Some(at);
        };
        open[top] = match open[top] {
            Due::Entry => Due::Entry,
            Due::Key => Due::Value,
            Due::Value => Due::Key,
        };
    }
}

/// `+5`, `-0` and `007` are numbers too: refusing them would refuse torrents
/// that were accepted before.
fn number(digits: &[u8]) -> Option<i64> {
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// The string at `at`, and where it ends.
fn string(text: &[u8], at: usize) -> Option<(&[u8], usize)> {
    let mut length = 0usize;
    let mut start = at;
    loop {
        let c = *text.get(start)?;
        start += 1;
        match c {
            b'0'..=b'9' => {
                length = length.checked_mul(10)?.checked_add(usize::from(c - b'0'))?;
            }
            b':' if start > at + 1 => break,
            _ => return None,
        }
    }
    // Compared by what is left: a sum with the position could overflow
    if length > text.len() - start {
        return None;
    }
    Some((&text[start..start + length], start + length))
}

/// A value in a text that has been checked. The functions do not fail: a
/// value of another type is no string, has no entries, and so on.
#[derive(Clone, Copy, Debug)]
pub struct Value<'a> {
    text: &'a [u8],
    at: usize,
}

impl<'a> Value<'a> {
    /// The value that begins at that place.
    pub fn new(text: &'a [u8], at: usize) -> Value<'a> {
        Value { text, at }
    }

    /// Where the value begins. No text is long enough for this to be wrong.
    pub fn place(self) -> u32 {
        self.at as u32
    }

    /// The value at another place in the same text.
    pub fn other(self, place: u32) -> Value<'a> {
        Value::new(self.text, place as usize)
    }

    fn byte(self) -> u8 {
        self.text.get(self.at).copied().unwrap_or(b'e')
    }

    /// Where the value ends.
    pub fn end(self) -> usize {
        let mut at = self.at;
        let mut depth = 0usize;
        while let Some(c) = self.text.get(at) {
            match c {
                b'l' | b'd' => {
                    depth += 1;
                    at += 1;
                    continue;
                }
                b'e' => {
                    depth = depth.saturating_sub(1);
                    at += 1;
                }
                b'i' => {
                    let length = self.text[at..].iter().position(|c| *c == b'e');
                    at += length.map_or(1, |length| length + 1);
                }
                _ => at = string(self.text, at).map_or(self.text.len(), |(_, end)| end),
            }
            if depth == 0 {
                break;
            }
        }
        at
    }

    /// The text of the value itself.
    pub fn raw(self) -> &'a [u8] {
        &self.text[self.at..self.end()]
    }

    /// The bytes of a string.
    pub fn string(self) -> Option<&'a [u8]> {
        string(self.text, self.at).map(|(string, _)| string)
    }

    /// The bytes of a string; none for anything else.
    pub fn bytes(self) -> &'a [u8] {
        self.string().unwrap_or_default()
    }

    /// A number.
    pub fn number(self) -> Option<i64> {
        let digits = match self.byte() {
            b'i' => &self.text[self.at + 1..],
            _ => return None,
        };
        number(&digits[..digits.iter().position(|c| *c == b'e')?])
    }

    /// Whether it is a list.
    pub fn is_list(self) -> bool {
        self.byte() == b'l'
    }

    /// Whether it is a dictionary.
    pub fn is_dictionary(self) -> bool {
        self.byte() == b'd'
    }

    /// The entries of a list.
    pub fn entries(self) -> impl Iterator<Item = Value<'a>> {
        let mut next = self.is_list().then_some(self.at + 1);
        std::iter::from_fn(move || {
            let entry = Value::new(self.text, next?);
            next = (entry.byte() != b'e').then(|| entry.end());
            next.map(|_| entry)
        })
    }

    /// The members of a dictionary: each key, which is a string, and its
    /// value. When a key is there twice the last one counts.
    pub fn members(self) -> impl Iterator<Item = (Value<'a>, Value<'a>)> {
        let mut next = self.is_dictionary().then_some(self.at + 1);
        std::iter::from_fn(move || {
            let key = Value::new(self.text, next?);
            let (_, end) = string(self.text, key.at)?;
            let value = Value::new(self.text, end);
            next = Some(value.end());
            Some((key, value))
        })
    }
}
