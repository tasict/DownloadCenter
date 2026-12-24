// Shared with the build script.

/// The first `{name}` in a text: where it begins and ends. A name is letters
/// of ASCII, digits and underscores.
pub fn next(text: &str) -> Option<(usize, usize)> {
    let mut from = 0;
    loop {
        let start = from + text[from..].find('{')?;
        let name = text.as_bytes()[start + 1..].iter();
        let word = |c: &&u8| c.is_ascii_alphanumeric() || **c == b'_';
        let end = start + 1 + name.take_while(word).count();
        if end > start + 1 && text.as_bytes().get(end) == Some(&b'}') {
            return Some((start, end + 1));
        }
        // What was read has no other brace in it
        from = end;
    }
}

/// Passes on the text between the placeholders, and the placeholders.
pub fn split<'a>(text: &'a str, mut fixed: impl FnMut(&'a str), mut name: impl FnMut(&'a str)) {
    let mut rest = text;
    while let Some((start, end)) = next(rest) {
        fixed(&rest[..start]);
        name(&rest[start..end]);
        rest = &rest[end..];
    }
    fixed(rest);
}
