use std::borrow::Cow;

use serde::Serialize;

use crate::link::{FICHIER_DOMAINS, RAPIDGATOR_DOMAINS, Service};

/// A service as the interface shows it. The title, the label and the help are
/// English and are translated by the API.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ServiceInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<Cow<'static, str>>,
    pub hosts: Vec<&'static str>,
    pub id: Service,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_username: Option<bool>,
    /// Works without an account, and none can be saved for it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub no_account: bool,
    /// What the secret of an account is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret_label: Option<Cow<'static, str>>,
    pub title: Cow<'static, str>,
}

/// The services, in the order they are shown.
pub fn services() -> Vec<ServiceInfo> {
    let service = |id: Service, title: &'static str, secret, hosts: &[&'static str], help| {
        let secret: &'static str = secret;
        let help: &'static str = help;
        ServiceInfo {
            help: Some(help.into()),
            hosts: hosts.to_vec(),
            id,
            needs_username: Some(id == Service::Rapidgator),
            no_account: false,
            secret_label: Some(secret.into()),
            title: title.into(),
        }
    };
    vec![
        service(
            Service::OneFichier,
            "1fichier",
            "API key",
            &FICHIER_DOMAINS[..3],
            "Generate a key under Account settings › API in 1fichier (requires a Premium or Access plan).",
        ),
        service(
            Service::Rapidgator,
            "Rapidgator",
            "Password",
            RAPIDGATOR_DOMAINS,
            "Signs in to the official API with your Rapidgator account (email) and password; requires a Premium account.",
        ),
        service(
            Service::RealDebrid,
            "Real-Debrid",
            "API token",
            &["real-debrid.com"],
            "Copy the API token from real-debrid.com/apitoken. One account can download from many file-hosting sites.",
        ),
        service(
            Service::AllDebrid,
            "AllDebrid",
            "API key",
            &["alldebrid.com"],
            "Create an API key at alldebrid.com/apikeys. One account can download from many file-hosting sites.",
        ),
        service(
            Service::Cookies,
            "Other sites (cookies)",
            "cookies.txt content",
            &[],
            "Export cookies.txt (Netscape format) after signing in, using a browser extension, and paste it here; works for other sites that require sign-in.",
        ),
        ServiceInfo {
            help: None,
            hosts: vec!["drive.google.com", "drive.usercontent.google.com"],
            id: Service::GoogleDrive,
            needs_username: None,
            no_account: true,
            secret_label: None,
            title: "Google Drive".into(),
        },
    ]
}
