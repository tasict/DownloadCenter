//! Names of tasks come from strangers: here they become text that a service
//! shows as it is.

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use dcd_compat::url::Url;

/// Keeps text from being read as markup of Slack, whose mentions and links are
/// made of these characters.
pub fn slack(text: &str) -> String {
    let text = text.replace('&', "&amp;");
    text.replace('<', "&lt;").replace('>', "&gt;")
}

/// Keeps text from being read as Markdown or as a mention by Discord.
pub fn discord(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if r"\*_~`|>[]()#-@<:".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The value of a header, encoded when it has more than ASCII in it.
pub fn header(text: &str) -> String {
    if text.chars().all(|c| c <= '~') {
        return text.to_owned();
    }
    format!("=?UTF-8?B?{}?=", BASE64_STANDARD.encode(text))
}

/// Whether it is an http or https address with a host.
pub fn is_web_address(text: &str) -> bool {
    Url::parse(text)
        .is_ok_and(|url| matches!(url.scheme.as_str(), "http" | "https") && !url.host.is_empty())
}
