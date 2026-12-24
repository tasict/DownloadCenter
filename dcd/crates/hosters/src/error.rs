use std::fmt;

use dcd_net::ProxyProblem;

/// Why a link does not lead to a download, or an account cannot be used. The
/// texts are for users, and the ones of 1.x are translated by looking them up,
/// word for word. None has an address in it or anything a user keeps secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// It is no http address.
    NoLink,
    Mega,
    NoAccount,
    Expired,
    NoTraffic,
    Missing,
    BadLogin,
    /// The account is not for this site.
    OtherSite,
    TryLater,
    /// AllDebrid said yes and gave nothing.
    NoAddress,
    NoCookies,
    BadCookies,
    DrivePrivate,
    DriveBusy,
    DrivePage,
    DriveFolder,
    /// The host and a fixed reason.
    Unreachable(String),
    /// No JSON, or not the JSON that was expected.
    BadAnswer(u16),
    /// What a service said that fits none of these.
    Said {
        service: &'static str,
        text: String,
    },
    Proxy(ProxyProblem),
    Store(dcd_store::Error),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Failure::NoLink => "url_not_supported",
            Failure::Mega => "MEGA is not supported yet (it uses its own end-to-end encryption)",
            Failure::NoAccount => {
                "Free downloads that require a captcha or a countdown are not supported. Add a file-hosting account for this site under Settings › Site accounts"
            }
            Failure::Expired => {
                "File-hosting account expired. Update it under Settings › Site accounts"
            }
            Failure::NoTraffic => "The file-hosting account has used up today's traffic",
            Failure::Missing => "The file does not exist or has been deleted",
            Failure::BadLogin => {
                "File-hosting account verification failed. Check the user name and password or API key"
            }
            Failure::OtherSite => "This file-hosting account does not support this site",
            Failure::TryLater => {
                "The file-hosting site cannot provide a download address right now. Try again later"
            }
            Failure::NoAddress => "AllDebrid returned no download address",
            Failure::NoCookies => {
                "cookies.txt has no valid cookies for this site. Export it again"
            }
            Failure::BadCookies => {
                "Cannot understand this cookies.txt. Export it in Netscape format"
            }
            Failure::DrivePrivate => {
                "This Google Drive file is not shared publicly. Ask its owner to share it with “Anyone with the link”"
            }
            Failure::DriveBusy => {
                "Too many people have downloaded this Google Drive file recently. Try again later"
            }
            Failure::DrivePage => {
                "Google Drive did not hand out the file (it sent a web page instead)"
            }
            Failure::DriveFolder => {
                "Google Drive folder links are not supported yet. Open the folder and add the links of its files"
            }
            Failure::Unreachable(why) => {
                return write!(f, "Cannot connect to the file-hosting site: {why}");
            }
            Failure::BadAnswer(status) => {
                return write!(
                    f,
                    "Invalid response from the file-hosting site (HTTP {status})"
                );
            }
            Failure::Said { service, text } => return write!(f, "{service}: {text}"),
            Failure::Proxy(problem) => return problem.fmt(f),
            Failure::Store(error) => return error.fmt(f),
        })
    }
}

impl std::error::Error for Failure {}

impl Failure {
    /// Takes what is secret, and addresses, out of what a service said.
    pub(crate) fn without(self, secrets: &[&str]) -> Failure {
        match self {
            Failure::Said { service, text } => Failure::Said {
                service,
                text: said(&text, secrets),
            },
            other => other,
        }
    }
}

impl From<dcd_net::Error> for Failure {
    fn from(error: dcd_net::Error) -> Failure {
        match error.kind() {
            dcd_net::ErrorKind::Proxy(problem) => Failure::Proxy(*problem),
            _ => Failure::Unreachable(error.to_string()),
        }
    }
}

impl From<dcd_store::Error> for Failure {
    fn from(error: dcd_store::Error) -> Failure {
        Failure::Store(error)
    }
}

/// Longer is no message but a page.
const MOST: usize = 200;

/// What a service said, to be shown and stored: it can repeat the link and even
/// the login it was given.
pub(crate) fn said(text: &str, secrets: &[&str]) -> String {
    let mut text = text.to_owned();
    // Less than that is no secret but a letter of the message
    for secret in secrets.iter().filter(|s| s.len() >= 4) {
        let escaped = dcd_compat::url::escape(secret, dcd_compat::url::Part::Query);
        text = text.replace(secret, "***").replace(&escaped, "***");
    }
    let words: Vec<String> = text.split(char::is_whitespace).map(without_query).collect();
    let mut text = words.join(" ");
    text.retain(|c| !c.is_control());
    if let Some((at, _)) = text.char_indices().nth(MOST) {
        text.truncate(at);
        text.push('…');
    }
    text
}

/// Cuts an address in a message down to its host.
fn without_query(word: &str) -> String {
    if let Some((before, address)) = word.split_once("://") {
        let host = address.split(['/', '?', '#']).next().unwrap_or_default();
        let host = host.rsplit('@').next().unwrap_or_default();
        return format!("{before}://{host}/…");
    }
    match word.find('?') {
        Some(at) if word.contains('/') => format!("{}…", &word[..at]),
        _ => word.to_owned(),
    }
}
