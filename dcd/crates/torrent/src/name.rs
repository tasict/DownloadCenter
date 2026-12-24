use dcd_compat::text::lossy;

/// Makes a name usable as a single path component: no separators, no control
/// characters, and never `.` or `..`. Can be empty.
pub fn safe_name(name: impl AsRef<[u8]>) -> String {
    let name: String = lossy(name.as_ref())
        .chars()
        .filter(|c| !c.is_ascii_control())
        .map(|c| if matches!(c, '/' | '\\') { '_' } else { c })
        .collect();
    let name = name.trim();
    if !name.is_empty() && name.bytes().all(|c| c == b'.') {
        return "_".to_owned();
    }
    name.to_owned()
}
