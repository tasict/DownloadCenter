//! The JSON files in the repository and on the site, written byte for byte as
//! they always were: a change of the program is no change of the files.

use dcd_compat::json;
use serde::Serialize;

use crate::console::Result;

/// One line, with the characters that mean something in HTML escaped.
pub fn line<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    Ok(json::string(value)? + "\n")
}

/// One value per line, each level indented by `step`, escaped like [`line`].
pub fn lines<T: Serialize + ?Sized>(value: &T, step: &str) -> Result<String> {
    Ok(indent(&json::string(value)?, step) + "\n")
}

/// The same without escaping HTML, for a file that people read.
pub fn plain_lines<T: Serialize + ?Sized>(value: &T, step: &str) -> Result<String> {
    let text = serde_json::to_string(value)?;
    // They are only in strings, and end a line in old versions of JavaScript
    let text = text.replace('\u{2028}', "\\u2028");
    let text = text.replace('\u{2029}', "\\u2029");
    Ok(indent(&text, step) + "\n")
}

/// Spreads JSON without white space over lines.
fn indent(json: &str, step: &str) -> String {
    let mut out = String::with_capacity(2 * json.len());
    let (mut depth, mut in_string, mut escaped) = (0, false, false);
    let mut before = None;
    let line = |out: &mut String, depth: usize| {
        out.push('\n');
        out.push_str(&step.repeat(depth));
    };
    for c in json.chars() {
        if in_string {
            in_string = escaped || c != '"';
            escaped = !escaped && c == '\\';
            out.push(c);
            before = Some(c);
            continue;
        }
        if matches!(c, '}' | ']') {
            depth -= 1;
        }
        // An empty list or object stays on its line
        let opened = matches!(before, Some('{' | '['));
        if opened != matches!(c, '}' | ']') || before == Some(',') {
            line(&mut out, depth);
        }
        out.push(c);
        match c {
            '{' | '[' => depth += 1,
            '"' => in_string = true,
            ':' => out.push(' '),
            _ => {}
        }
        before = Some(c);
    }
    out
}
