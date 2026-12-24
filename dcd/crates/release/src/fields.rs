/// The parts of a text between white space, and the text without the white
/// space around it. What is not UTF-8 counts as part of a word.
pub fn fields(text: &[u8]) -> (Vec<&[u8]>, &[u8]) {
    let (mut fields, mut start, mut at) = (Vec::new(), None, 0);
    for chunk in text.utf8_chunks() {
        for (i, c) in chunk.valid().char_indices() {
            match (c.is_whitespace(), start) {
                (true, Some(from)) => {
                    fields.push(from..at + i);
                    start = None;
                }
                (false, None) => start = Some(at + i),
                _ => {}
            }
        }
        at += chunk.valid().len();
        if !chunk.invalid().is_empty() {
            start = start.or(Some(at));
            at += chunk.invalid().len();
        }
    }
    fields.extend(start.map(|from| from..at));
    let trimmed = match (fields.first(), fields.last()) {
        (Some(first), Some(last)) => &text[first.start..last.end],
        _ => &[],
    };
    (
        fields.into_iter().map(|field| &text[field]).collect(),
        trimmed,
    )
}

/// A text in quotes, as it stands in error messages.
pub fn quote(text: &[u8]) -> String {
    let mut out = String::from("\"");
    for chunk in text.utf8_chunks() {
        for c in chunk.valid().chars() {
            match c {
                '"' | '\\' => out.extend(['\\', c]),
                '\u{7}' => out += "\\a",
                '\u{8}' => out += "\\b",
                '\u{b}' => out += "\\v",
                '\u{c}' => out += "\\f",
                '\t' => out += "\\t",
                '\n' => out += "\\n",
                '\r' => out += "\\r",
                '\0'..='\u{1f}' | '\u{7f}' => out += &format!("\\x{:02x}", u32::from(c)),
                _ if is_printable(c) => out.push(c),
                '\0'..='\u{ffff}' => out += &format!("\\u{:04x}", u32::from(c)),
                _ => out += &format!("\\U{:08x}", u32::from(c)),
            }
        }
        for byte in chunk.invalid() {
            out += &format!("\\x{byte:02x}");
        }
    }
    out + "\""
}

fn is_printable(c: char) -> bool {
    // Alone, a combining character would be escaped too
    let mut text = [b'a', 0, 0, 0, 0];
    let length = 1 + c.encode_utf8(&mut text[1..]).len();
    let text = std::str::from_utf8(&text[..length]).unwrap_or_default();
    c == ' ' || !c.is_whitespace() && text.escape_debug().count() == 2
}
