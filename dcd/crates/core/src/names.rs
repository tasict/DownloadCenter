//! Names of files.

/// The name to try when `name` is taken: itself for 0, then `name (1)` and so
/// on, before the extension of a file. Names need not be UTF-8.
pub fn unique_name(name: &[u8], number: u32, folder: bool) -> Vec<u8> {
    if number == 0 {
        return name.to_vec();
    }
    let mut stem = name.len();
    if !folder && let Some(dot) = name.iter().rposition(|c| *c == b'.') {
        stem = dot;
        if name[..stem].ends_with(b".tar") {
            stem -= 4;
        }
    }
    let number = format!(" ({number})");
    [&name[..stem], number.as_bytes(), &name[stem..]].concat()
}

/// A name a user typed in, without what would make it a path. Empty when
/// nothing is left of it.
pub fn clean_name(name: &str) -> String {
    let name = name.replace('/', "_");
    match name.trim() {
        "." | ".." => String::new(),
        name => name.to_owned(),
    }
}
