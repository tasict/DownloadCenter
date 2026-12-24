//! The one way out. Every request of a search, for a `.torrent` and for a plugin
//! file is made here.

use std::time::Duration;

use dcd_net::{Caller, Error, ErrorKind, Net, Purpose, Request, Response};
use http::header::{
    ACCEPT, ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED, LOCATION, USER_AGENT,
};
use http::{HeaderMap, HeaderName, StatusCode};
use tokio::time::timeout;

use crate::failure::{Failure, Reason};
use crate::hit::is_magnet;

/// For everything, redirects and the last byte included.
const TIME: Duration = Duration::from_secs(15);
const REDIRECTS: usize = 3;

/// The largest answers, in bytes.
pub(crate) const ANSWER: u64 = 2 << 20;

/// Whoever searches, a request takes the proxy of a regular user and never
/// reaches this NAS: the address was written by somebody else, or can lead on to
/// anywhere. `net` decides both again for every redirect.
pub(crate) struct Fetcher {
    net: Net,
    agent: String,
}

/// What to ask for.
pub(crate) struct Ask<'a> {
    pub url: &'a str,
    /// Of the plugin. They can have a key in them, so they go to its own server
    /// only.
    pub headers: &'a [(String, String)],
    pub accept: &'static str,
    pub limit: u64,
    /// Of the copy that is here already.
    pub known: Option<&'a Stamp>,
    pub purpose: Purpose,
}

/// How a server tells one version of a document from another.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub etag: String,
    pub modified: String,
}

pub(crate) struct Answer {
    pub status: u16,
    pub body: Vec<u8>,
    /// Where it came from in the end.
    pub url: String,
    pub stamp: Stamp,
}

pub(crate) enum Got {
    Answer(Answer),
    /// A redirect to a magnet link, which nobody can follow here.
    Magnet(String),
}

impl Fetcher {
    pub(crate) fn new(net: Net, version: &str) -> Fetcher {
        let agent = format!("DownloadCenter/{version} (+https://github.com/tasict/DownloadCenter)");
        Fetcher { net, agent }
    }

    pub(crate) fn net(&self) -> &Net {
        &self.net
    }

    pub(crate) async fn get(&self, ask: Ask<'_>) -> Result<Got, Failure> {
        let got = timeout(TIME, self.follow(&ask)).await;
        got.unwrap_or_else(|_| Err(Failure::new(Reason::TimedOut)))
    }

    async fn follow(&self, ask: &Ask<'_>) -> Result<Got, Failure> {
        let first = self.request(ask.url, ask, ask.headers)?;
        let mut request = first.clone();
        let mut redirects = 0;
        loop {
            let answer = self.net.send(&request).await.map_err(failure)?;
            if answer.status.is_redirection()
                && let Some(link) = header(&answer.headers, LOCATION).filter(|to| is_magnet(to))
            {
                return Ok(Got::Magnet(link));
            }
            let Some(next) = request.redirect(&answer, u32::MAX) else {
                return read(&request, answer).await;
            };
            if redirects == REDIRECTS {
                return Err(not_connected("too many redirects"));
            }
            redirects += 1;
            let next = next.map_err(failure)?;
            let headers = if same_server(&first, &next) {
                ask.headers
            } else {
                &[]
            };
            request = self.request(&next.url().to_string(), ask, headers)?;
        }
    }

    fn request(
        &self,
        url: &str,
        ask: &Ask<'_>,
        headers: &[(String, String)],
    ) -> Result<Request, Failure> {
        let mut request = Request::get(url, Caller::System, ask.purpose.clone())
            .and_then(|request| request.header(ACCEPT.as_str(), ask.accept))
            .map_err(failure)?;
        for (name, value) in headers {
            request = request.header(name, value).map_err(failure)?;
        }
        let known = ask.known.into_iter().flat_map(|stamp| {
            [
                (IF_NONE_MATCH, stamp.etag.as_str()),
                (IF_MODIFIED_SINCE, &stamp.modified),
            ]
        });
        for (name, value) in known.chain([(USER_AGENT, self.agent.as_str())]) {
            if !value.is_empty() {
                request = request.header(name.as_str(), value).map_err(failure)?;
            }
        }
        Ok(request.timeout(TIME).limit(ask.limit))
    }
}

async fn read(request: &Request, answer: Response) -> Result<Got, Failure> {
    let status = answer.status;
    if status.is_redirection() && status != StatusCode::NOT_MODIFIED {
        return Err(not_connected("redirect without a usable address"));
    }
    let of = |name| header(&answer.headers, name).unwrap_or_default();
    let stamp = Stamp {
        etag: of(ETAG),
        modified: of(LAST_MODIFIED),
    };
    Ok(Got::Answer(Answer {
        status: status.as_u16(),
        body: answer.bytes().await.map_err(failure)?,
        url: request.url().to_string(),
        stamp,
    }))
}

fn header(headers: &HeaderMap, name: HeaderName) -> Option<String> {
    let value = headers.get(name)?;
    Some(String::from_utf8_lossy(value.as_bytes()).into_owned())
}

fn same_server(one: &Request, other: &Request) -> bool {
    let server = |request: &Request| {
        let url = request.url();
        let port = match (url.port(), url.scheme.as_str()) {
            ("", "https") => "443".to_owned(),
            ("", _) => "80".to_owned(),
            (port, _) => port.to_owned(),
        };
        (
            url.scheme.clone(),
            url.hostname().to_ascii_lowercase(),
            port,
        )
    };
    server(one) == server(other)
}

fn not_connected(detail: &str) -> Failure {
    Failure::with(Reason::NotConnected, detail)
}

fn failure(error: Error) -> Failure {
    let kind = error.kind();
    match kind {
        ErrorKind::AddressNotAllowed(_) | ErrorKind::PortNotAllowed(_) => {
            Failure::new(Reason::NotAllowed)
        }
        ErrorKind::Proxy(_) => Failure::new(Reason::NoProxy),
        ErrorKind::TunnelRefused { .. } => Failure::with(Reason::NoProxy, "tunnel refused"),
        ErrorKind::TimedOut => Failure::new(Reason::TimedOut),
        ErrorKind::TooLarge => Failure::new(Reason::TooLarge),
        _ => not_connected(&kind.to_string()),
    }
}

#[cfg(test)]
#[path = "tests/fetch.rs"]
mod tests;
