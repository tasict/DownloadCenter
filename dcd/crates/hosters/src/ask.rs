use std::time::{Duration, Instant};

use dcd_compat::json::Any;
use dcd_compat::url::Query;
use dcd_net::{Caller, Net, Purpose, Request, Response, ShareLink};
use http::Method;

use crate::error::Failure;
use crate::value::object;

const AGENT: &str = "DownloadCenter/1.0";
/// For a whole question, redirects and the last byte of the answer included.
const PATIENCE: Duration = Duration::from_secs(20);
/// The most of an answer that is read.
const ANSWER: u64 = 4 << 20;
const REDIRECTS: u32 = 10;

/// A link that somebody downloads.
#[derive(Clone, Copy)]
pub struct Link<'a> {
    pub url: &'a str,
    /// The owner of the task. Nobody else's accounts are used.
    pub owner: &'a str,
    /// Whether the owner is an administrator, for the rules about proxies.
    pub admin: bool,
    /// The proxy chosen for the task: empty or `auto`, `none`, or an id.
    pub proxy: &'a str,
    /// `None` for a task that uses no account. Else the id of the account that
    /// was chosen, or that led to the address before; it counts when it fits.
    pub account: Option<&'a str>,
}

/// Where the services are.
#[derive(Clone, Debug)]
pub(crate) struct Bases {
    pub one_fichier: String,
    pub rapidgator: String,
    pub real_debrid: String,
    pub all_debrid: String,
    pub drive: String,
}

impl Default for Bases {
    fn default() -> Bases {
        Bases {
            one_fichier: "https://api.1fichier.com/v1".into(),
            rapidgator: "https://rapidgator.net/api/v2".into(),
            real_debrid: "https://api.real-debrid.com/rest/1.0".into(),
            all_debrid: "https://api.alldebrid.com/v4".into(),
            drive: crate::services::drive::DOWNLOAD.into(),
        }
    }
}

/// Asks the services: about a link through the proxy of its download, because
/// many give an address only to the one who asked for it; about anything else
/// through the default proxy.
#[derive(Clone, Copy)]
pub(crate) struct Ask<'a> {
    pub net: &'a Net,
    pub bases: &'a Bases,
    pub link: Option<&'a Link<'a>>,
    /// Seconds since 1970.
    pub now: i64,
}

impl Ask<'_> {
    fn request(&self, method: Method, url: &str) -> Result<Request, Failure> {
        let caller = self
            .link
            .map_or(Caller::System, |link| Caller::Program { admin: link.admin });
        let about = self.link.map(|link| ShareLink {
            url: link.url.to_owned(),
            proxy: link.proxy.to_owned(),
        });
        let request = Request::new(method, url, caller, Purpose::Hoster { about })?;
        Ok(request.header("User-Agent", AGENT)?)
    }

    pub fn get(&self, url: &str) -> Result<Request, Failure> {
        self.request(Method::GET, url)
    }

    pub fn post_json(&self, url: &str, body: &serde_json::Value) -> Result<Request, Failure> {
        let request = self.request(Method::POST, url)?;
        Ok(request.body("application/json", body.to_string())?)
    }

    pub fn post_form(&self, url: &str, name: &str, value: &str) -> Result<Request, Failure> {
        let mut form = Query::default();
        form.add(name, value);
        let request = self.request(Method::POST, url)?;
        Ok(request.body("application/x-www-form-urlencoded", form.encode())?)
    }

    /// Sends a request and follows redirects as long as `next` lets it.
    pub async fn send(
        &self,
        mut request: Request,
        most: u32,
        next: impl Fn(Result<Request, dcd_net::Error>) -> Result<Request, Failure>,
    ) -> Result<Response, Failure> {
        let start = Instant::now();
        loop {
            let left = PATIENCE.saturating_sub(start.elapsed());
            let answer = self.net.send(&request.clone().timeout(left)).await?;
            let Some(following) = request.redirect(&answer, most) else {
                return Ok(answer);
            };
            request = next(following)?;
        }
    }

    /// The status and the body of the answer.
    async fn answer(&self, request: Request) -> Result<(u16, Vec<u8>), Failure> {
        let request = request.header("Accept", "application/json")?.limit(ANSWER);
        let answer = self.send(request, REDIRECTS, |next| Ok(next?)).await?;
        Ok((answer.status.as_u16(), answer.beginning().await?))
    }

    /// The status and the object of the answer, which may be empty.
    pub async fn object(&self, request: Request) -> Result<(u16, Any), Failure> {
        let (status, body) = self.answer(request).await?;
        let object = object(&body).ok_or(Failure::BadAnswer(status))?;
        Ok((status, object))
    }

    /// The names of sites in an answer. `lists` finds them.
    pub async fn any(&self, request: Request) -> Result<(u16, Any), Failure> {
        let (status, body) = self.answer(request).await?;
        let mut any = Any::default();
        if !body.trim_ascii().is_empty() {
            let read = dcd_compat::json::decode(&body, &mut any);
            read.map_err(|_| Failure::BadAnswer(status))?;
        }
        Ok((status, any))
    }
}
