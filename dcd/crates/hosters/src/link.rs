use dcd_compat::text::{lossy, lower, trim};
use dcd_compat::url::{Part, Url, unescape};
use serde::Serialize;

/// Who can turn a link into a download.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum Service {
    #[serde(rename = "1fichier")]
    OneFichier,
    #[serde(rename = "rapidgator")]
    Rapidgator,
    #[serde(rename = "realdebrid")]
    RealDebrid,
    #[serde(rename = "alldebrid")]
    AllDebrid,
    /// Any site, with the cookies of a browser.
    #[serde(rename = "cookies")]
    Cookies,
    #[serde(rename = "mega")]
    Mega,
    #[serde(rename = "gdrive")]
    GoogleDrive,
}

impl Service {
    /// How the database and the API call it.
    pub fn id(self) -> &'static str {
        match self {
            Service::OneFichier => "1fichier",
            Service::Rapidgator => "rapidgator",
            Service::RealDebrid => "realdebrid",
            Service::AllDebrid => "alldebrid",
            Service::Cookies => "cookies",
            Service::Mega => "mega",
            Service::GoogleDrive => "gdrive",
        }
    }

    /// The service of an account; `None` for the login of a site.
    pub(crate) fn of_kind(kind: &str) -> Option<Service> {
        use Service::{AllDebrid, Cookies, OneFichier, Rapidgator, RealDebrid};
        [OneFichier, Rapidgator, RealDebrid, AllDebrid, Cookies]
            .into_iter()
            .find(|service| service.id() == kind)
    }
}

pub(crate) const FICHIER_DOMAINS: &[&str] = &[
    "1fichier.com",
    "alterupload.com",
    "cjoint.net",
    "desfichiers.com",
    "dfichiers.com",
    "megadl.fr",
    "mesfichiers.org",
    "piecejointe.net",
    "pjointe.com",
    "tenvoi.com",
    "dl4free.com",
];
pub(crate) const RAPIDGATOR_DOMAINS: &[&str] = &["rapidgator.net", "rg.to", "rapidgator.asia"];
const MEGA_DOMAINS: &[&str] = &["mega.nz", "mega.co.nz", "mega.io"];

/// The host of a link, without `www.`; `None` when it is no web address.
pub(crate) fn host_of(link: &str) -> Option<String> {
    let url = web_address(link)?;
    let host = lower(&url.hostname());
    let host = host.strip_prefix("www.").unwrap_or(&host);
    (!host.is_empty()).then(|| host.to_owned())
}

fn web_address(link: &str) -> Option<Url> {
    let url = Url::parse(trim(link.as_bytes())).ok()?;
    matches!(url.scheme.as_str(), "http" | "https").then_some(url)
}

/// Whether a host is a domain or something under it.
pub(crate) fn is_under(host: &str, domain: &str) -> bool {
    let above = host.strip_suffix(domain);
    above.is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// The host of the site an account names, which can be given as an address.
pub(crate) fn site_host(site: &str) -> String {
    let site = lower(site);
    match Url::parse(&site) {
        Ok(url) if !url.host.is_empty() => url.hostname().into_owned(),
        _ => site,
    }
}

/// The hoster a host belongs to.
pub(crate) fn hoster(host: &str) -> Option<Service> {
    let known = [
        (Service::OneFichier, FICHIER_DOMAINS),
        (Service::Rapidgator, RAPIDGATOR_DOMAINS),
        (Service::Mega, MEGA_DOMAINS),
    ];
    let of = |domains: &[&str]| domains.iter().any(|domain| is_under(host, domain));
    let found = known.into_iter().find(|(_, domains)| of(domains));
    found.map(|(service, _)| service)
}

/// The name of the file a link has in it, without the `.html` some sites put
/// behind it; empty when there is none.
pub(crate) fn file_name(link: &str) -> String {
    let Ok(url) = Url::parse(link) else {
        return String::new();
    };
    let last = |path: &[u8]| {
        let end = path.iter().rposition(|c| *c != b'/').map_or(0, |at| at + 1);
        let from = path[..end].iter().rposition(|c| *c == b'/');
        path[from.map_or(0, |at| at + 1)..end].to_vec()
    };
    let name = last(url.path());
    if name == b"." {
        return String::new();
    }
    // Some links are escaped twice
    let name = unescape(&name, Part::Path).unwrap_or(name);
    let name = lossy(&name).into_owned();
    match name.strip_suffix(".html") {
        Some(short) => short.to_owned(),
        None => name,
    }
}

/// What a link to Google Drive leads to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DriveLink {
    pub id: String,
    /// Older links have one, and need it.
    pub key: String,
    pub folder: bool,
}

impl DriveLink {
    /// Recognises the links to files and folders that people share.
    pub fn of(link: &str) -> Option<DriveLink> {
        let url = web_address(link)?;
        let host = lower(&url.hostname());
        let query = url.query();
        let parameter = |name| lossy(query.get(name).unwrap_or_default()).into_owned();
        let path = lossy(url.path()).into_owned();
        let steps = without_user(&path);
        let (id, folder) = match (host.strip_prefix("www.").unwrap_or(&host), &steps[..]) {
            ("drive.google.com", ["file", "d", id, ..]) => ((*id).to_owned(), false),
            ("drive.google.com", ["drive", "folders", id, ..]) => ((*id).to_owned(), true),
            ("drive.google.com", ["folderview"]) => (parameter("id"), true),
            ("drive.google.com", ["open" | "uc"])
            | ("docs.google.com", ["uc"])
            | ("drive.usercontent.google.com", ["download" | "uc"]) => (parameter("id"), false),
            _ => return None,
        };
        let plain = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-');
        (id.len() >= 10 && id.bytes().all(plain)).then(|| DriveLink {
            id,
            key: parameter("resourcekey"),
            folder,
        })
    }
}

/// The steps of a path without `u/<number>`, which chooses a login.
fn without_user(path: &str) -> Vec<&str> {
    let mut steps = path.trim_matches('/').split('/').peekable();
    let mut out = Vec::new();
    while let Some(step) = steps.next() {
        let chooses = |next: &&str| next.parse::<i64>().is_ok();
        if step != "u" || steps.next_if(chooses).is_none() {
            out.push(step);
        }
    }
    out
}
