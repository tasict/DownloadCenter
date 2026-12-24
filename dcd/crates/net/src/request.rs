use std::fmt;
use std::time::Duration;

use bytes::Bytes;
use dcd_compat::url::Url;
use http::header::{
    ACCEPT, ACCEPT_ENCODING, ACCEPT_LANGUAGE, AUTHORIZATION, CONNECTION, CONTENT_LENGTH,
    CONTENT_TYPE, HOST, HeaderMap, HeaderName, HeaderValue, PROXY_AUTHORIZATION, RANGE, TE,
    TRAILER, TRANSFER_ENCODING, UPGRADE, USER_AGENT,
};
use http::uri::PathAndQuery;
use http::{Method, StatusCode, Uri};

use crate::client::Response;
use crate::error::{Error, ErrorKind};
use crate::policy::{Caller, Purpose};
use crate::proxy::{Proxy, basic};
use crate::url::{ascii_host, join};

/// Sent by requests that do not name a program. Servers have seen it from every
/// version so far.
pub(crate) const USER_AGENT_DEFAULT: &str = "Go-http-client/1.1";

/// Where a request goes, read out of its URL once: what is checked, what is
/// connected to and what is sent are the same.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Endpoint {
    pub https: bool,
    pub host: String,
    pub port: u16,
    /// As in the URL, or the usual one.
    pub port_text: String,
    /// The value of `Host`.
    pub authority: String,
}

impl Endpoint {
    pub(crate) fn of(url: &Url) -> Result<Endpoint, ErrorKind> {
        let https = match url.scheme.as_str() {
            "https" => true,
            "http" => false,
            _ => return Err(ErrorKind::BadUrl),
        };
        if !url.opaque.is_empty() {
            return Err(ErrorKind::BadUrl);
        }
        let host = ascii_host(&url.hostname()).ok_or(ErrorKind::BadUrl)?;
        let mut authority = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.clone()
        };
        let port_text = match url.port() {
            "" if https => "443",
            "" => "80",
            given => {
                authority = format!("{authority}:{given}");
                given
            }
        };
        let port = port_text
            .parse()
            .ok()
            .filter(|p| *p > 0)
            .ok_or(ErrorKind::BadUrl)?;
        Ok(Endpoint {
            https,
            host,
            port,
            port_text: port_text.to_owned(),
            authority,
        })
    }
}

/// A request to another machine.
#[derive(Clone)]
pub struct Request {
    pub(crate) method: Method,
    pub(crate) url: Url,
    pub(crate) to: Endpoint,
    headers: HeaderMap,
    body: Bytes,
    pub(crate) caller: Caller,
    pub(crate) purpose: Purpose,
    pub(crate) timeout: Duration,
    pub(crate) limit: u64,
    redirects: u32,
    /// The proxy the answer came through that led here.
    pub(crate) former: Option<Proxy>,
}

/// Neither the path and the query nor the headers, which can hold secrets.
impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} for {:?}",
            self.method, self.to.authority, self.purpose
        )
    }
}

impl Request {
    /// It has 30 seconds from the first step to the last byte of the answer,
    /// whose body may be 1 MiB large.
    pub fn new(
        method: Method,
        url: impl AsRef<[u8]>,
        caller: Caller,
        purpose: Purpose,
    ) -> Result<Request, Error> {
        let bad = |kind| Error::new("", kind);
        let url = Url::parse(url).map_err(|_| bad(ErrorKind::BadUrl))?;
        Ok(Request {
            to: Endpoint::of(&url).map_err(bad)?,
            method,
            url,
            headers: HeaderMap::new(),
            body: Bytes::new(),
            caller,
            purpose,
            timeout: Duration::from_secs(30),
            limit: 1 << 20,
            redirects: 0,
            former: None,
        })
    }

    pub fn get(url: impl AsRef<[u8]>, caller: Caller, purpose: Purpose) -> Result<Request, Error> {
        Request::new(Method::GET, url, caller, purpose)
    }

    /// Sets a header. Those that belong to the connection are left out: what
    /// they say is decided when the request is sent.
    pub fn header(mut self, name: &str, value: impl AsRef<[u8]>) -> Result<Request, Error> {
        let bad = || Error::new(self.to.host.clone(), ErrorKind::BadHeader);
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| bad())?;
        let value = HeaderValue::from_bytes(value.as_ref()).map_err(|_| bad())?;
        let ours = [
            HOST,
            CONNECTION,
            CONTENT_LENGTH,
            TRANSFER_ENCODING,
            PROXY_AUTHORIZATION,
            TE,
            TRAILER,
            UPGRADE,
        ];
        if !ours.contains(&name) && name != "proxy-connection" && name != "keep-alive" {
            self.headers.insert(name, value);
        }
        Ok(self)
    }

    pub fn body(self, content_type: &str, body: impl Into<Bytes>) -> Result<Request, Error> {
        self.untyped_body(body).header("Content-Type", content_type)
    }

    /// A body without `Content-Type`, or with one that is set as a header.
    pub fn untyped_body(mut self, body: impl Into<Bytes>) -> Request {
        self.body = body.into();
        self
    }

    /// The time for everything, the body of the answer included.
    pub fn timeout(self, timeout: Duration) -> Request {
        Request { timeout, ..self }
    }

    /// The largest body of an answer, packed or unpacked.
    pub fn limit(self, limit: u64) -> Request {
        Request { limit, ..self }
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    /// The request that follows a redirect, `None` when the answer is none, and
    /// an error after more than `most` of them. It has the same caller and
    /// purpose, and everything is decided again for its address, except that no
    /// server can lead it out of its proxy. At another server it keeps no header
    /// that could be meant for the first one only.
    pub fn redirect(&self, answer: &Response, most: u32) -> Option<Result<Request, Error>> {
        let keeps_body = match answer.status {
            StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND | StatusCode::SEE_OTHER => false,
            StatusCode::TEMPORARY_REDIRECT | StatusCode::PERMANENT_REDIRECT => true,
            _ => return None,
        };
        let location = answer.headers.get(http::header::LOCATION)?;
        let fail = |kind| Some(Err(Error::new(self.to.host.clone(), kind)));
        if self.redirects >= most {
            return fail(ErrorKind::TooManyRedirects);
        }
        let Ok(mut url) = join(&self.url, location.as_bytes()) else {
            return fail(ErrorKind::BadUrl);
        };
        // A server does not choose the login for the next one
        url.user = None;
        let to = match Endpoint::of(&url) {
            Ok(to) => to,
            Err(kind) => return fail(kind),
        };
        let mut next = Request {
            url,
            to,
            redirects: self.redirects + 1,
            former: answer.proxy.clone(),
            ..self.clone()
        };
        let from = &self.to;
        let same_server = (next.to.https, next.to.port) == (from.https, from.port)
            && next.to.host.eq_ignore_ascii_case(&from.host);
        if !keeps_body {
            next.body = Bytes::new();
            next.headers.remove(CONTENT_TYPE);
            if self.method != Method::HEAD {
                next.method = Method::GET;
            }
        }
        if !same_server {
            let harmless = [
                ACCEPT,
                ACCEPT_ENCODING,
                ACCEPT_LANGUAGE,
                USER_AGENT,
                CONTENT_TYPE,
            ];
            next.headers = harmless
                .into_iter()
                .filter_map(|name| Some((self.headers.get(&name)?.clone(), name)))
                .filter(|(_, name)| *name != CONTENT_TYPE || keeps_body)
                .map(|(value, name)| (name, value))
                .collect();
        }
        Some(Ok(next))
    }

    /// Whether the answer is unpacked here: nobody asked for packed data.
    pub(crate) fn unpacks(&self) -> bool {
        let asked = self.headers.contains_key(ACCEPT_ENCODING) || self.headers.contains_key(RANGE);
        !asked && self.method != Method::HEAD
    }

    /// What is written to the connection; `through` is an HTTP proxy that reads
    /// the request itself, which it does only when there is no tunnel.
    pub(crate) fn message(
        &self,
        through: Option<&Proxy>,
    ) -> Result<http::Request<http_body_util::Full<Bytes>>, ErrorKind> {
        let value = |text: &str| HeaderValue::from_str(text).map_err(|_| ErrorKind::BadHeader);
        let mut headers = HeaderMap::with_capacity(self.headers.len() + 7);
        // In the order servers have seen so far
        headers.insert(HOST, value(&self.to.authority)?);
        let agent = self.headers.get(USER_AGENT).cloned();
        headers.insert(
            USER_AGENT,
            agent.unwrap_or(HeaderValue::from_static(USER_AGENT_DEFAULT)),
        );
        if !self.purpose.keeps_connections() {
            headers.insert(CONNECTION, HeaderValue::from_static("close"));
        }
        if !self.body.is_empty() || !matches!(self.method, Method::GET | Method::HEAD) {
            headers.insert(CONTENT_LENGTH, self.body.len().into());
        }
        let mut own: Vec<_> = self
            .headers
            .iter()
            .filter(|(name, _)| *name != USER_AGENT)
            .collect();
        if let Some(user) = self.url.user.as_ref()
            && !self.headers.contains_key(AUTHORIZATION)
        {
            let login = basic(&user.name, user.password.as_deref().unwrap_or_default());
            headers.insert(AUTHORIZATION, value(&login)?);
        }
        own.sort_by_key(|(name, _)| name.as_str());
        headers.extend(
            own.into_iter()
                .map(|(name, value)| (name.clone(), value.clone())),
        );
        if self.unpacks() {
            headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
        }
        if let Some(login) = through.and_then(Proxy::basic) {
            headers.insert(PROXY_AUTHORIZATION, value(&login)?);
        }
        let path = request_target(&self.url).ok_or(ErrorKind::BadUrl)?;
        let uri = match through {
            None => Uri::from(path),
            Some(_) => Uri::builder()
                .scheme("http")
                .authority(self.to.authority.as_str())
                .path_and_query(path)
                .build()
                .map_err(|_| ErrorKind::BadUrl)?,
        };
        let mut message = http::Request::new(http_body_util::Full::new(self.body.clone()));
        *message.method_mut() = self.method.clone();
        *message.uri_mut() = uri;
        *message.headers_mut() = headers;
        Ok(message)
    }
}

/// The path and the query as they are sent. What cannot be in a request line is
/// escaped.
fn request_target(url: &Url) -> Option<PathAndQuery> {
    let mut plain = url.clone();
    plain.clear_fragment();
    plain.user = None;
    let text = plain.to_bytes();
    let host = text.windows(3).position(|w| w == b"://")? + 3;
    let at = text[host..].iter().position(|c| matches!(c, b'/' | b'?'));
    let text = at.map_or(&b""[..], |i| &text[host + i..]);
    let mut out = Vec::with_capacity(text.len() + 1);
    if !text.starts_with(b"/") {
        out.push(b'/');
    }
    for c in text {
        match c {
            0..=b' ' | b'"' | b'#' | b'<' | b'>' | 0x7f.. => {
                out.extend_from_slice(format!("%{c:02X}").as_bytes());
            }
            _ => out.push(*c),
        }
    }
    PathAndQuery::try_from(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_targets() {
        for (url, want) in [
            ("http://h.example", "/"),
            ("http://h.example?a=b", "/?a=b"),
            (
                "http://u:p@h.example/a%2Fb/%E4%BD%A0?x=1&y=a%20b#f",
                "/a%2Fb/%E4%BD%A0?x=1&y=a%20b",
            ),
            (
                "http://h.example/\u{4f60} a?q=\u{4f60} b",
                "/%E4%BD%A0%20a?q=%E4%BD%A0%20b",
            ),
            ("http://h.example/?a|b{c}\"<>^`\\", "/?a|b{c}%22%3C%3E^`\\"),
        ] {
            let got = request_target(&Url::parse(url).unwrap());
            assert_eq!(got.unwrap().as_str(), want, "{url}");
        }
        // Whatever a query holds, it can be sent as one line
        for c in (0..=255_u8).filter(|c| *c != b'#') {
            if let Ok(url) = Url::parse([b"http://h.example/p?a", &[c][..], b"z"].concat()) {
                assert!(request_target(&url).is_some(), "{c}");
            }
        }
    }

    #[test]
    fn endpoints() {
        for bad in [
            "",
            "h.example",
            "ftp://h.example/",
            "http:h.example",
            "http:///x",
            "http://h.example:0/",
            "http://h.example:65536/",
            "http://a%20b/",
            "http://[fe80::1%25lo]/",
            "http://.:80/",
        ] {
            let e = Request::get(bad, Caller::System, Purpose::Search).unwrap_err();
            assert_eq!(e.to_string(), "not an http address", "{bad}");
        }
        let r = Request::get(
            "HTTPS://u:secret@H.example:0443/key?token=x",
            Caller::System,
            Purpose::Search,
        );
        let r = r.unwrap();
        assert_eq!(
            (r.to.host.as_str(), r.to.port, r.to.port_text.as_str()),
            ("H.example", 443, "0443")
        );
        assert_eq!(format!("{r:?}"), "GET H.example:0443 for Search");
        assert!(r.clone().header("X-A", "a\r\nX-B: c").is_err() && r.header("a b", "c").is_err());
    }
}
