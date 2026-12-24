//! Reading into values that exist.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use super::check::{self, SyntaxError};
use crate::text::lossy;

/// The most of a request body that is read; what is behind it is cut off, and
/// what is left is then no JSON.
pub const BODY_LIMIT: usize = 4 << 20;

/// A value that JSON can be read into.
///
/// The rules are those of the 1.x daemon, and clients depend on them:
///
/// - What the text does not mention keeps its value. An object that comes
///   twice, or whose member comes twice, is read twice into the same value.
/// - `null` changes nothing, except that an [`Option`], a list, a map and an
///   [`Any`] become empty.
/// - An entry of a list is read into the entry that is at its place already.
///   An entry of a map starts anew.
/// - A value of the wrong type is an error, but the rest is still read. Some
///   routes ignore the error and use what they got.
///
/// Structs implement it with [`json_fields!`](crate::json_fields).
pub trait Decode {
    /// Reads the next value, all of it, whatever it is.
    fn decode(&mut self, json: &mut Reader<'_>);
}

/// Reads JSON into a value. Nothing is changed when the text is not JSON;
/// everything that fits is when only the type of something is wrong.
pub fn decode<T: Decode + ?Sized>(text: &[u8], into: &mut T) -> Result<(), ReadError> {
    check::check(text).map_err(ReadError::Syntax)?;
    let mut reader = Reader {
        text,
        at: 0,
        error: None,
    };
    into.decode(&mut reader);
    match reader.error {
        None => Ok(()),
        Some(error) => Err(ReadError::Type(error)),
    }
}

/// Reads the body of a request like [`decode`]. A request without a body
/// changes nothing, and only the first [`BODY_LIMIT`] bytes are looked at.
pub fn decode_body<T: Decode + ?Sized>(body: &[u8], into: &mut T) -> Result<(), BodyError> {
    if body.is_empty() {
        return Ok(());
    }
    decode(&body[..body.len().min(BODY_LIMIT)], into).map_err(BodyError)
}

/// Why JSON was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadError {
    /// It is no JSON; nothing was read.
    Syntax(SyntaxError),
    /// The first value of the wrong type; the others were read.
    Type(TypeError),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReadError::Syntax(error) => error.fmt(f),
            ReadError::Type(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ReadError {}

/// [`ReadError`] as the answer to a request says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BodyError(pub ReadError);

impl fmt::Display for BodyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Invalid JSON format: {}", self.0)
    }
}

impl std::error::Error for BodyError {}

/// A value that is not of the type that is needed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeError {
    found: String,
    wanted: &'static str,
    /// Where it is, the outermost name last.
    path: Vec<String>,
}

impl fmt::Display for TypeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "json: cannot unmarshal {} into ", self.found)?;
        if self.path.is_empty() {
            return write!(f, "a value of type {}", self.wanted);
        }
        f.write_str("field ")?;
        for (i, name) in self.path.iter().rev().enumerate() {
            write!(f, "{}{name}", if i > 0 { "." } else { "" })?;
        }
        write!(f, " of type {}", self.wanted)
    }
}

impl std::error::Error for TypeError {}

/// A place in a text that is known to be JSON.
#[derive(Debug)]
pub struct Reader<'a> {
    text: &'a [u8],
    at: usize,
    error: Option<TypeError>,
}

impl<'a> Reader<'a> {
    fn byte(&self) -> u8 {
        self.text.get(self.at).copied().unwrap_or_default()
    }

    /// The first byte of the next value.
    fn peek(&mut self) -> u8 {
        while matches!(self.byte(), b' ' | b'\t' | b'\r' | b'\n') {
            self.at += 1;
        }
        self.byte()
    }

    fn null(&mut self) -> bool {
        let null = self.peek() == b'n';
        if null {
            self.at += 4;
        }
        null
    }

    fn number(&mut self) -> Option<&'a str> {
        if !matches!(self.peek(), b'-' | b'0'..=b'9') {
            return None;
        }
        let start = self.at;
        while matches!(self.byte(), b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
            self.at += 1;
        }
        std::str::from_utf8(&self.text[start..self.at]).ok()
    }

    fn string(&mut self) -> Option<Cow<'a, str>> {
        if self.peek() != b'"' {
            return None;
        }
        let start = self.at + 1;
        let escaped = self.pass_string();
        let end = (self.at.min(self.text.len()) - 1).max(start);
        let text = &self.text[start..end];
        Some(if escaped {
            unescape(text).into()
        } else {
            lossy(text)
        })
    }

    /// Goes behind a string; whether there is an escape in it.
    fn pass_string(&mut self) -> bool {
        let mut escaped = false;
        self.at += 1;
        while self.at < self.text.len() {
            match self.byte() {
                b'"' => break,
                b'\\' => {
                    escaped = true;
                    self.at += 2;
                }
                _ => self.at += 1,
            }
        }
        self.at += 1;
        escaped
    }

    /// Goes behind the next value without recursion; returns its text.
    fn pass(&mut self) -> &'a [u8] {
        self.peek();
        let start = self.at;
        let mut depth = 0usize;
        while self.at < self.text.len() {
            match self.byte() {
                b'"' => {
                    self.pass_string();
                }
                b'{' | b'[' => {
                    depth += 1;
                    self.at += 1;
                    continue;
                }
                b'}' | b']' => {
                    depth = depth.saturating_sub(1);
                    self.at += 1;
                }
                b' ' | b'\t' | b'\r' | b'\n' | b',' | b':' => {
                    self.at += 1;
                    continue;
                }
                // A number or a word, up to what separates it from the next
                _ => {
                    while !matches!(
                        self.byte(),
                        0 | b' ' | b'\t' | b'\r' | b'\n' | b',' | b':' | b'}' | b']'
                    ) {
                        self.at += 1;
                    }
                }
            }
            if depth == 0 {
                break;
            }
        }
        self.text.get(start..self.at).unwrap_or_default()
    }

    /// Notes that the next value has the wrong type and goes behind it.
    fn mismatch(&mut self, wanted: &'static str) {
        let found = match self.peek() {
            b'{' => "object".to_owned(),
            b'[' => "array".to_owned(),
            b'"' => "string".to_owned(),
            b't' | b'f' => "bool".to_owned(),
            _ => "number".to_owned(),
        };
        self.pass();
        self.fail(found, wanted);
    }

    fn fail(&mut self, found: String, wanted: &'static str) {
        if self.error.is_none() {
            self.error = Some(TypeError {
                found,
                wanted,
                path: Vec::new(),
            });
        }
    }

    /// Runs `read` and puts `name` before the place of an error in it.
    fn within(&mut self, name: impl FnOnce() -> String, read: impl FnOnce(&mut Self)) {
        let before = self.error.is_some();
        read(self);
        if let (false, Some(error)) = (before, &mut self.error) {
            error.path.push(name());
        }
    }

    /// Reads a list, one call per entry; each has to read one value. Returns
    /// false, with the error noted, when the next value is no list.
    fn list(&mut self, mut entry: impl FnMut(&mut Self, usize)) -> bool {
        if self.peek() != b'[' {
            self.mismatch("list");
            return false;
        }
        self.at += 1;
        let mut index = 0;
        loop {
            match self.peek() {
                b',' => self.at += 1,
                b']' | 0 => break,
                _ => {
                    self.within(|| index.to_string(), |json| entry(json, index));
                    index += 1;
                }
            }
        }
        self.at += 1;
        true
    }

    /// Reads an object, one call per member; each has to read one value.
    fn object(&mut self, mut member: impl FnMut(&mut Self, Cow<'a, str>)) {
        if self.peek() != b'{' {
            self.mismatch("object");
            return;
        }
        self.at += 1;
        loop {
            match self.peek() {
                b',' => self.at += 1,
                b'"' => {
                    let name = self.string().unwrap_or_default();
                    self.peek();
                    self.at += 1;
                    member(self, name);
                }
                _ => break,
            }
        }
        self.at += 1;
    }

    /// Reads an object into the fields of a struct: `field` reads the value
    /// of the field at that place in `names`. For [`json_fields!`].
    ///
    /// [`json_fields!`]: crate::json_fields
    #[doc(hidden)]
    pub fn fields(&mut self, names: &[&'static str], mut field: impl FnMut(&mut Self, usize)) {
        if self.null() {
            return;
        }
        self.object(|json, name| {
            let index = names
                .iter()
                .position(|known| *known == name)
                .or_else(|| names.iter().position(|known| same_letters(known, &name)));
            match index {
                Some(index) => json.within(|| names[index].to_owned(), |json| field(json, index)),
                None => {
                    json.pass();
                }
            }
        });
    }
}

/// Whether a name from a client means a field: letter case does not count,
/// and two characters beyond ASCII are letters in another case too.
fn same_letters(field: &str, name: &str) -> bool {
    let fold = |c: char| match c {
        '\u{17f}' => 's',
        '\u{212a}' => 'k',
        _ => c.to_ascii_lowercase(),
    };
    field.chars().map(fold).eq(name.chars().map(fold))
}

/// Resolves the escapes of a string; half of a surrogate pair becomes U+FFFD.
fn unescape(text: &[u8]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.iter().position(|c| *c == b'\\') {
        out.push_str(&lossy(&rest[..at]));
        let (c, length) = match rest.get(at + 1) {
            Some(b'u') => {
                let first = hex(rest, at);
                let pair = hex(rest, at + 6);
                match (first, pair) {
                    (0xd800..=0xdbff, 0xdc00..=0xdfff) => {
                        (0x10000 + ((first - 0xd800) << 10) + (pair - 0xdc00), 12)
                    }
                    _ => (first, 6),
                }
            }
            Some(b'b') => (0x08, 2),
            Some(b'f') => (0x0c, 2),
            Some(b'n') => (0x0a, 2),
            Some(b'r') => (0x0d, 2),
            Some(b't') => (0x09, 2),
            Some(c) => (u32::from(*c), 2),
            None => (0xfffd, 1),
        };
        out.push(char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER));
        rest = rest.get(at + length..).unwrap_or_default();
    }
    out.push_str(&lossy(rest));
    out
}

/// The number of a `\uXXXX`; 0, which is no surrogate, when there is none.
fn hex(text: &[u8], at: usize) -> u32 {
    match text.get(at..at + 6) {
        Some([b'\\', b'u', digits @ ..]) => std::str::from_utf8(digits)
            .ok()
            .and_then(|digits| u32::from_str_radix(digits, 16).ok())
            .unwrap_or_default(),
        _ => 0,
    }
}

impl Decode for String {
    fn decode(&mut self, json: &mut Reader<'_>) {
        if json.null() {
            return;
        }
        match json.string() {
            Some(text) => *self = text.into_owned(),
            None => json.mismatch("string"),
        }
    }
}

impl Decode for bool {
    fn decode(&mut self, json: &mut Reader<'_>) {
        match json.peek() {
            b'n' => {
                json.pass();
            }
            value @ (b't' | b'f') => {
                *self = value == b't';
                json.pass();
            }
            _ => json.mismatch("bool"),
        }
    }
}

/// Whole numbers only: `5.0` and `5e0` are refused, and what does not fit.
impl Decode for i64 {
    fn decode(&mut self, json: &mut Reader<'_>) {
        if json.null() {
            return;
        }
        match json.number() {
            Some(text) => match text.parse() {
                Ok(number) => *self = number,
                Err(_) => json.fail(format!("number {text}"), "integer"),
            },
            None => json.mismatch("integer"),
        }
    }
}

impl Decode for f64 {
    fn decode(&mut self, json: &mut Reader<'_>) {
        if json.null() {
            return;
        }
        match json.number() {
            Some(text) => match text.parse::<f64>() {
                Ok(number) if number.is_finite() => *self = number,
                _ => json.fail(format!("number {text}"), "number"),
            },
            None => json.mismatch("number"),
        }
    }
}

impl<T: Decode + Default> Decode for Option<T> {
    fn decode(&mut self, json: &mut Reader<'_>) {
        if json.null() {
            *self = None;
        } else {
            self.get_or_insert_default().decode(json);
        }
    }
}

/// Where `null` and `[]` are not the same use `Option<Vec<T>>`.
impl<T: Decode + Default> Decode for Vec<T> {
    fn decode(&mut self, json: &mut Reader<'_>) {
        if json.null() {
            self.clear();
            return;
        }
        let mut length = 0;
        let list = json.list(|json, index| {
            if index == self.len() {
                self.push(T::default());
            }
            if let Some(entry) = self.get_mut(index) {
                entry.decode(json);
            }
            length = index + 1;
        });
        if list {
            self.truncate(length);
        }
    }
}

/// The names are taken as they are, letter case included.
impl<T: Decode + Default> Decode for BTreeMap<String, T> {
    fn decode(&mut self, json: &mut Reader<'_>) {
        if json.null() {
            self.clear();
            return;
        }
        json.object(|json, name| {
            let mut value = T::default();
            json.within(|| name.to_string(), |json| value.decode(json));
            self.insert(name.into_owned(), value);
        });
    }
}

/// A value of any type, kept as the text it came as, so that its depth costs
/// nothing. `null` and absent are the same.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Any(Vec<u8>);

impl Any {
    /// The value, to look at.
    pub fn value(&self) -> AnyRef<'_> {
        AnyRef(if self.0.is_empty() { b"null" } else { &self.0 })
    }
}

impl Decode for Any {
    fn decode(&mut self, json: &mut Reader<'_>) {
        if json.null() {
            self.0.clear();
            return;
        }
        let text = json.pass();
        self.0 = text.to_vec();
        if let Some(number) = too_large(text) {
            json.fail(format!("number {number}"), "number");
        }
    }
}

/// The first number of a value that is too large for a double.
fn too_large(text: &[u8]) -> Option<&str> {
    let mut json = Reader {
        text,
        at: 0,
        error: None,
    };
    while json.at < text.len() {
        match json.byte() {
            b'"' => {
                json.pass_string();
            }
            b'-' | b'0'..=b'9' => {
                let number = json.number()?;
                if number.parse::<f64>().is_ok_and(f64::is_infinite) {
                    return Some(number);
                }
            }
            _ => json.at += 1,
        }
    }
    None
}

/// A value inside an [`Any`].
#[derive(Clone, Copy, Debug)]
pub struct AnyRef<'a>(&'a [u8]);

impl<'a> AnyRef<'a> {
    fn reader(self) -> Reader<'a> {
        Reader {
            text: self.0,
            at: 0,
            error: None,
        }
    }

    /// Whether it is `null` or was not there.
    pub fn is_null(self) -> bool {
        self.0.first() == Some(&b'n')
    }

    /// The text of a string.
    pub fn as_str(self) -> Option<Cow<'a, str>> {
        self.reader().string()
    }

    /// A number; see [`truncate`](crate::number::truncate) for a whole one.
    pub fn as_f64(self) -> Option<f64> {
        self.reader().number()?.parse().ok()
    }

    /// `true` or `false`.
    pub fn as_bool(self) -> Option<bool> {
        match self.0.first() {
            Some(b't') => Some(true),
            Some(b'f') => Some(false),
            _ => None,
        }
    }

    /// The entries of a list.
    pub fn items(self) -> Option<Items<'a>> {
        self.open(b'[').map(Items)
    }

    /// The members of an object in the order of the text. A name can be there
    /// more than once; the last one counts.
    pub fn members(self) -> Option<Members<'a>> {
        self.open(b'{').map(Members)
    }

    fn open(self, bracket: u8) -> Option<Reader<'a>> {
        let mut json = self.reader();
        let open = json.peek() == bracket;
        json.at += 1;
        open.then_some(json)
    }
}

impl fmt::Display for AnyRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&lossy(self.0))
    }
}

/// See [`AnyRef::items`].
#[derive(Debug)]
pub struct Items<'a>(Reader<'a>);

impl<'a> Iterator for Items<'a> {
    type Item = AnyRef<'a>;

    fn next(&mut self) -> Option<AnyRef<'a>> {
        loop {
            match self.0.peek() {
                b',' => self.0.at += 1,
                b']' | 0 => return None,
                _ => return Some(AnyRef(self.0.pass())),
            }
        }
    }
}

/// See [`AnyRef::members`].
#[derive(Debug)]
pub struct Members<'a>(Reader<'a>);

impl<'a> Iterator for Members<'a> {
    type Item = (Cow<'a, str>, AnyRef<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.peek() == b',' {
            self.0.at += 1;
        }
        self.0.peek();
        let name = self.0.string()?;
        self.0.peek();
        self.0.at += 1;
        Some((name, AnyRef(self.0.pass())))
    }
}

/// Implements [`Decode`](crate::json::Decode) for a struct: the fields that
/// can be given, each with its name in JSON when that is not its own. Names
/// are found whatever their letter case; unknown ones are ignored.
///
/// ```
/// #[derive(Default)]
/// struct Pause {
///     minutes: i64,
///     kind: String,
/// }
/// dcd_compat::json_fields!(Pause { minutes, kind => "type" });
///
/// let mut pause = Pause::default();
/// dcd_compat::json::decode(br#"{"Minutes": 5, "type": "x"}"#, &mut pause).unwrap();
/// assert_eq!((pause.minutes, pause.kind.as_str()), (5, "x"));
/// ```
#[macro_export]
macro_rules! json_fields {
    ($type:ty { $($field:ident $(=> $name:literal)?),* $(,)? }) => {
        impl $crate::json::Decode for $type {
            fn decode(&mut self, json: &mut $crate::json::Reader<'_>) {
                const NAMES: &[&str] = &[$($crate::json_fields!(@ $field $($name)?)),*];
                json.fields(NAMES, |json, index| {
                    let mut place = 0;
                    $(
                        if index == place {
                            return $crate::json::Decode::decode(&mut self.$field, json);
                        }
                        place += 1;
                    )*
                    let _ = place;
                });
            }
        }
    };
    (@ $field:ident) => { stringify!($field) };
    (@ $field:ident $name:literal) => { $name };
}
