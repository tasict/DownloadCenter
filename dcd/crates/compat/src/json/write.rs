//! The bytes of an answer.

use std::fmt::{Display, LowerExp};
use std::io::{self, Write};

use serde::Serialize;
use serde_json::ser::{Formatter, Serializer};

/// Writes a value the way the REST API answers it, on one line that ends in
/// `\n`. The buffer can be used again for the next answer.
///
/// Fails when the value cannot be JSON, such as a map whose keys are lists.
pub fn line<T: Serialize + ?Sized>(out: &mut Vec<u8>, value: &T) -> serde_json::Result<()> {
    append(out, value)?;
    out.push(b'\n');
    Ok(())
}

/// Writes a value without the line end, as it is kept in the database.
pub fn append<T: Serialize + ?Sized>(out: &mut Vec<u8>, value: &T) -> serde_json::Result<()> {
    value.serialize(&mut Serializer::with_formatter(out, Contract))
}

/// Like [`append`], as text.
pub fn string<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<String> {
    let mut out = Vec::new();
    append(&mut out, value)?;
    String::from_utf8(out).map_err(serde::ser::Error::custom)
}

/// What differs from serde_json: the characters that mean something in HTML
/// and the two line separators of JavaScript are escaped, and numbers have an
/// exponent only when they are very small or very large, but no `.0`.
struct Contract;

impl Formatter for Contract {
    fn write_f64<W: ?Sized + Write>(&mut self, out: &mut W, number: f64) -> io::Result<()> {
        let plain = number == 0.0 || (1e-6..1e21).contains(&number.abs());
        float(out, number, plain)
    }

    fn write_f32<W: ?Sized + Write>(&mut self, out: &mut W, number: f32) -> io::Result<()> {
        let plain = number == 0.0 || (1e-6..1e21).contains(&number.abs());
        float(out, number, plain)
    }

    // Called for the parts of a string between the characters every JSON
    // writer escapes
    fn write_string_fragment<W: ?Sized + Write>(
        &mut self,
        out: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        let bytes = fragment.as_bytes();
        let mut written = 0;
        for (at, byte) in bytes.iter().enumerate() {
            let (escape, length): (&[u8], _) = match byte {
                b'<' => (b"\\u003c", 1),
                b'>' => (b"\\u003e", 1),
                b'&' => (b"\\u0026", 1),
                0xe2 => match bytes.get(at + 1..at + 3) {
                    Some([0x80, 0xa8]) => (b"\\u2028", 3),
                    Some([0x80, 0xa9]) => (b"\\u2029", 3),
                    _ => continue,
                },
                _ => continue,
            };
            out.write_all(&bytes[written..at])?;
            out.write_all(escape)?;
            written = at + length;
        }
        out.write_all(&bytes[written..])
    }
}

/// Both forms have the fewest digits that give the same number again.
fn float<W: ?Sized + Write>(
    out: &mut W,
    number: impl Display + LowerExp,
    plain: bool,
) -> io::Result<()> {
    if plain {
        return write!(out, "{number}");
    }
    let text = format!("{number:e}");
    match text.split_once('e') {
        Some((digits, power)) if !power.starts_with('-') => write!(out, "{digits}e+{power}"),
        _ => out.write_all(text.as_bytes()),
    }
}
