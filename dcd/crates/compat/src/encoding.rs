//! Hexadecimal, and the lenient decoders for base32 and base64: line ends
//! inside the text are skipped and the unused bits of the last character are
//! not looked at.

/// Writes bytes as hexadecimal digits in lower case.
pub fn hex(bytes: &[u8]) -> String {
    let digit = |value: u8| char::from(b"0123456789abcdef"[usize::from(value)]);
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(digit(byte >> 4));
        out.push(digit(byte & 15));
    }
    out
}

/// Decodes base32 (upper case, with its padding).
pub fn base32(text: &str) -> Option<Vec<u8>> {
    let digits = strip(text);
    if !digits.len().is_multiple_of(8) {
        return None;
    }
    let padding = padding(&digits);
    if !matches!(padding, 0 | 1 | 3 | 4 | 6) {
        return None;
    }
    decode(&digits[..digits.len() - padding], 5, |c| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'2'..=b'7' => Some(c - b'2' + 26),
        _ => None,
    })
}

/// Decodes base64 in the standard or the URL alphabet (not both in one text),
/// with the right padding or with none.
pub fn base64(text: &str) -> Option<Vec<u8>> {
    let mut digits = strip(text);
    let padding = padding(&digits);
    if padding > 0 && (padding > 2 || !digits.len().is_multiple_of(4)) {
        return None;
    }
    digits.truncate(digits.len() - padding);
    if digits.len() % 4 == 1 {
        return None;
    }
    let alphabet = |c: u8, last: [u8; 2]| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        _ if c == last[0] => Some(62),
        _ if c == last[1] => Some(63),
        _ => None,
    };
    decode(&digits, 6, |c| alphabet(c, *b"+/"))
        .or_else(|| decode(&digits, 6, |c| alphabet(c, *b"-_")))
}

fn strip(text: &str) -> Vec<u8> {
    text.bytes()
        .filter(|c| !matches!(c, b'\r' | b'\n'))
        .collect()
}

fn padding(digits: &[u8]) -> usize {
    digits.iter().rev().take_while(|c| **c == b'=').count()
}

/// Puts digits of a few bits each together; bits left over at the end are
/// dropped.
fn decode(digits: &[u8], bits: u32, value: impl Fn(u8) -> Option<u8>) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(digits.len() * bits as usize / 8);
    let (mut buffer, mut held) = (0u32, 0);
    for digit in digits {
        buffer = (buffer << bits | u32::from(value(*digit)?)) & 0xffff;
        held += bits;
        if held >= 8 {
            held -= 8;
            out.push((buffer >> held) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_hex() {
        assert_eq!(hex(b"\x00\x9f\xff"), "009fff");
    }

    #[test]
    fn decodes_base32() {
        assert_eq!(
            base32("MFRGGZDFMZTWQ2LK").as_deref(),
            Some(&b"abcdefghij"[..])
        );
        assert_eq!(base32("ME======").as_deref(), Some(&b"a"[..]));
        assert_eq!(base32("MFRGG===\n").as_deref(), Some(&b"abc"[..]));
        assert_eq!(base32("").as_deref(), Some(&b""[..]));
        for wrong in [
            "ME", "me======", "ME=====", "MFRGGZD1", "M=======", "MFRG G==", "====",
        ] {
            assert_eq!(base32(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn decodes_base64() {
        for text in ["YWI/", "YWI_", "YW\r\nI/", "\nYWI/\n"] {
            assert_eq!(base64(text).as_deref(), Some(&b"ab?"[..]), "{text}");
        }
        for text in ["YQ==", "YQ", "YR==", "YR", "YQ=\n="] {
            assert_eq!(base64(text).as_deref(), Some(&b"a"[..]), "{text}");
        }
        for wrong in [
            "Y", "YQ=", "YQ===", "Y===", "Y Q=", "YQ==YQ==", "+_+_", "é", "====", "=",
        ] {
            assert_eq!(base64(wrong), None, "{wrong}");
        }
        assert_eq!(base64("").as_deref(), Some(&b""[..]));
    }
}
