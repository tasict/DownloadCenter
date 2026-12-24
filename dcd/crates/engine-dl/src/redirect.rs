//! Redirects are followed by dcd, one at a time: every new address is checked
//! like the first one, and what was meant for one server stays there.

use dcd_compat::text::lossy;
use dcd_compat::url::Url;
use dcd_engine::code;

use crate::failure::Failure;

pub(crate) const MAX_REDIRECTS: u32 = 10;

/// The headers that go to another server too. Every other one (cookies, tokens,
/// whatever the task added) stays with the server it was meant for, like the
/// login.
const SAFE: [&str; 4] = ["accept", "accept-encoding", "accept-language", "if-range"];

pub(crate) fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// The address a `Location` leads to: http or https only, without a login.
pub(crate) fn target(from: &str, location: &str) -> Result<String, Failure> {
    let from = Url::parse(from).map_err(|_| Failure::new(code::UNKNOWN, "bad URL"))?;
    let mut to = dcd_net::join(&from, location.trim())
        .map_err(|_| Failure::new(code::BAD_RESPONSE, "bad redirect"))?;
    if !matches!(to.scheme.as_str(), "http" | "https") || to.host.is_empty() {
        return Err(Failure::new(code::UNKNOWN, "unsupported protocol"));
    }
    to.user = None;
    to.clear_fragment();
    Ok(lossy(&to.to_bytes()).into_owned())
}

/// The same host and port, and not from https down to http.
pub(crate) fn same_origin(a: &str, b: &str) -> bool {
    let (Ok(a), Ok(b)) = (Url::parse(a), Url::parse(b)) else {
        return false;
    };
    let port = |url: &Url| match (url.port(), url.scheme.as_str()) {
        ("", "https") => "443".to_owned(),
        ("", _) => "80".to_owned(),
        (port, _) => port.to_owned(),
    };
    a.hostname().to_lowercase() == b.hostname().to_lowercase()
        && port(&a) == port(&b)
        && !(a.scheme == "https" && b.scheme == "http")
}

/// Leaves only the headers any server may see.
pub(crate) fn keep_safe(headers: &mut Vec<String>) {
    headers.retain(|line| {
        line.split_once(':')
            .is_some_and(|(name, _)| SAFE.contains(&name.trim().to_ascii_lowercase().as_str()))
    });
}
