//! Text the way the 1.x daemon handled it: bytes that are not UTF-8, letter
//! case, and the order of names.

use std::borrow::Cow;
use std::cmp::Ordering;

/// Makes text of bytes from outside: every byte that is not part of valid
/// UTF-8 becomes one U+FFFD. ([`String::from_utf8_lossy`] writes only one for
/// a sequence that is cut off.)
pub fn lossy(bytes: &[u8]) -> Cow<'_, str> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Cow::Borrowed(text),
        Err(_) => {
            let mut text = String::with_capacity(bytes.len() + 8);
            for chunk in bytes.utf8_chunks() {
                text.push_str(chunk.valid());
                text.extend(chunk.invalid().iter().map(|_| char::REPLACEMENT_CHARACTER));
            }
            Cow::Owned(text)
        }
    }
}

/// Cuts white space off both ends; a byte that is not UTF-8 is none.
pub fn trim(bytes: &[u8]) -> &[u8] {
    let mut start = 0;
    let mut end = 0;
    let mut at = 0;
    let mut blank = true;
    for chunk in bytes.utf8_chunks() {
        let text = chunk.valid();
        if !text.trim_end().is_empty() {
            if blank {
                start = at + text.len() - text.trim_start().len();
                blank = false;
            }
            end = at + text.trim_end().len();
        }
        at += text.len();
        if !chunk.invalid().is_empty() {
            if blank {
                start = at;
                blank = false;
            }
            at += chunk.invalid().len();
            end = at;
        }
    }
    &bytes[start..end]
}

/// Lower-cases each character by itself, whatever stands around it: there is
/// no final sigma, and a character stays one character.
pub fn lower(text: &str) -> String {
    text.chars().map(lower_char).collect()
}

fn lower_char(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    // Only U+0130 has a longer lower case; its simple one is the first of it
    c.to_lowercase().next().unwrap_or(c)
}

/// The order of names in lists: letter case does not count, and runs of the
/// digits 0 to 9 are compared as numbers. Names that are equal by that are
/// sorted by their bytes, so only identical names are equal.
pub fn natural_order<A, B>(a: &A, b: &B) -> Ordering
where
    A: AsRef<[u8]> + ?Sized,
    B: AsRef<[u8]> + ?Sized,
{
    let (a, b) = (a.as_ref(), b.as_ref());
    natural(&lossy(a), &lossy(b)).then_with(|| a.cmp(b))
}

fn natural(mut a: &str, mut b: &str) -> Ordering {
    loop {
        let (Some(x), Some(y)) = (a.chars().next(), b.chars().next()) else {
            return a.is_empty().cmp(&b.is_empty()).reverse();
        };
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let (m, rest_a) = digits(a);
            let (n, rest_b) = digits(b);
            let order = m.len().cmp(&n.len()).then_with(|| m.cmp(n));
            if order.is_ne() {
                return order;
            }
            (a, b) = (rest_a, rest_b);
            continue;
        }
        let order = lower_char(x).cmp(&lower_char(y));
        if order.is_ne() {
            return order;
        }
        (a, b) = (&a[x.len_utf8()..], &b[y.len_utf8()..]);
    }
}

/// The digits at the start of a text, without leading zeros, and the rest.
fn digits(text: &str) -> (&str, &str) {
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (number, rest) = text.split_at(end);
    (number.trim_start_matches('0'), rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_bytes_are_replaced_one_by_one() {
        assert_eq!(lossy(b"plain"), "plain");
        assert_eq!(lossy(b"\xe5\xbd"), "\u{fffd}\u{fffd}");
        assert_eq!(lossy(b"a\xffb\xe5\xbd\xb1"), "a\u{fffd}b\u{5f71}");
        assert_eq!(lossy(b"\xed\xa0\x80"), "\u{fffd}\u{fffd}\u{fffd}");
    }

    #[test]
    fn trims_bytes() {
        for (bytes, inside) in [
            (&b""[..], &b""[..]),
            (b" \t\r\n ", b""),
            (b" a b\n", b"a b"),
            ("\u{3000}\u{a0}\u{85}a\u{2028}".as_bytes(), b"a"),
            (
                "\u{feff}a\u{200b}".as_bytes(),
                "\u{feff}a\u{200b}".as_bytes(),
            ),
            (b" \xa0 ", b"\xa0"),
            (b" \xff a \xff\x85", b"\xff a \xff\x85"),
            (b"a \xff b ", b"a \xff b"),
        ] {
            assert_eq!(trim(bytes), inside, "{bytes:?}");
        }
    }

    #[test]
    fn lower_case_is_letter_by_letter() {
        assert_eq!(lower("ΑΣ İX ÉA"), "ασ ix éa");
    }
}
