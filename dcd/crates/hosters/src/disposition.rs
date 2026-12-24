//! The name in a `Content-Disposition` header.

use dcd_compat::media;

/// `attachment; filename="a.bin"; filename*=UTF-8''%E6%B8%AC.bin`: the second
/// one counts when there are both. Empty when there is none, or when the header
/// is not well-formed.
pub(crate) fn file_name(header: &str) -> String {
    media::parse(header)
        .and_then(|(_, mut parameters)| parameters.remove("filename"))
        .unwrap_or_default()
}
