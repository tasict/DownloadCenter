//! Puts the version of the package (`QPKG_VER` in `qpkg.cfg`) into the
//! executable, so that the two can never differ.

use std::path::Path;

fn main() {
    let config = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../qpkg.cfg");
    println!("cargo::rerun-if-changed={}", config.display());
    let text = match std::fs::read_to_string(&config) {
        Ok(text) => text,
        Err(e) => return fail(&format!("cannot read {}: {e}", config.display())),
    };
    let mut versions = text
        .lines()
        .filter_map(|line| line.strip_prefix("QPKG_VER="));
    match (
        versions.next().map(|v| v.trim().trim_matches('"')),
        versions.next(),
    ) {
        (Some(v), None) if is_version(v) => println!("cargo::rustc-env=DC_VERSION={v}"),
        _ => {
            fail("qpkg.cfg needs exactly one line QPKG_VER=\"<major>.<minor>.<patch>[-<suffix>]\"")
        }
    }
}

/// `1.5.1` or `2.0.0-rc.1`
fn is_version(v: &str) -> bool {
    let (numbers, suffix) = v.split_once('-').unwrap_or((v, "0"));
    let parts: Vec<&str> = numbers.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && suffix
            .split('.')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn fail(message: &str) {
    println!("cargo::error={message}");
}
