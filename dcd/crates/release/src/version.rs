use std::cmp::Ordering;

/// The file name `qbuild` gives the package of one architecture.
pub fn package_name(version: &str, architecture: &str) -> String {
    format!("DownloadCenter_{version}_{architecture}.qpkg")
}

/// Whether a text is a version: `1.2.3`, or `1.2.3-beta.1` for a pre-release.
/// Versions end up in file names and in the script that installs them.
pub fn is_version(text: &str) -> bool {
    let (core, suffix) = cut(text);
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit());
    let named = |c: u8| c.is_ascii_alphanumeric() || c == b'.';
    let suffix = suffix.is_none_or(|suffix| !suffix.is_empty() && suffix.bytes().all(named));
    suffix && core.split('.').count() == 3 && core.split('.').all(digits)
}

/// Whether a version is a pre-release: it has a suffix.
pub fn is_prerelease(version: &str) -> bool {
    version.contains('-')
}

/// Orders versions. A pre-release comes before its release (`1.0.0-beta.2`,
/// `1.0.0`); the parts of its suffix compare as numbers when both are, and a
/// number comes before a text.
pub fn compare(a: &str, b: &str) -> Ordering {
    let ((a, a_suffix), (b, b_suffix)) = (cut(a), cut(b));
    let mut parts = (a.split('.'), b.split('.'));
    for _ in 0..3 {
        let (a, b) = (parts.0.next(), parts.1.next());
        let order = compare_parts(a.unwrap_or("0"), b.unwrap_or("0"));
        if order != Ordering::Equal {
            return order;
        }
    }
    let (a, b) = (a_suffix.unwrap_or(""), b_suffix.unwrap_or(""));
    if a.is_empty() || b.is_empty() {
        return a.is_empty().cmp(&b.is_empty());
    }
    let (mut a, mut b) = (a.split('.'), b.split('.'));
    loop {
        let order = match (a.next(), b.next()) {
            (Some(a), Some(b)) => compare_parts(a, b),
            (None, None) => return Ordering::Equal,
            (a, b) => return a.is_some().cmp(&b.is_some()),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

/// Whether a version is 2.0.0 or later, pre-releases of 2.0.0 included.
pub(crate) fn is_2_or_later(version: &str) -> bool {
    compare(cut(version).0, "2.0.0") != Ordering::Less
}

fn cut(version: &str) -> (&str, Option<&str>) {
    match version.split_once('-') {
        Some((core, suffix)) => (core, Some(suffix)),
        None => (version, None),
    }
}

fn compare_parts(a: &str, b: &str) -> Ordering {
    match (a.parse::<i64>(), b.parse::<i64>()) {
        (Ok(a), Ok(b)) => a.cmp(&b),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}
