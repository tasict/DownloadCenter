//! The one way out: every request of a channel and of its chat is sent here.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use dcd_compat::text::lossy;
use dcd_compat::url::Url;
use dcd_net::{Caller, Error, Net, Purpose, Request, Response};
use http::StatusCode;

use crate::outgoing::{Failure, Outgoing};

/// For a message, redirects and the last byte of the answer included.
pub const PATIENCE: Duration = Duration::from_secs(10);
/// How much of an answer to a message is read.
const ANSWER: u64 = 2048;
/// Followed like by 1.x, which stopped at the tenth.
const REDIRECTS: u32 = 9;

pub struct Client {
    pub net: Net,
    /// Without proxies, to look up names.
    pub resolver: Net,
}

/// What came back in the end.
pub struct Answer {
    pub status: StatusCode,
    pub body: Vec<u8>,
    /// Who answered. Only a proxy that looks up names itself knows it otherwise.
    at: Option<IpAddr>,
}

impl Client {
    /// Sends a message. `admin`: the owner of the channel is an administrator.
    pub async fn deliver(&self, outgoing: &Outgoing, admin: bool) -> Result<u16, Failure> {
        let answer = self.ask(outgoing, admin, PATIENCE, ANSWER).await?;
        let status = answer.status.as_u16();
        if answer.status.is_success() {
            return Ok(status);
        }
        // Whoever has a channel is not to read what is inside with it
        let is_inside = match answer.at {
            Some(at) => self.is_inside(at).await,
            // To ask for the name once more could give another address
            None => true,
        };
        let body = (!is_inside).then_some(&*answer.body);
        Err(Failure::of_answer(status, body))
    }

    /// Sends a request and follows redirects, all within `patience`. Of the
    /// answer it keeps the first `most` bytes.
    pub async fn ask(
        &self,
        outgoing: &Outgoing,
        admin: bool,
        patience: Duration,
        most: u64,
    ) -> Result<Answer, Failure> {
        let request = request(outgoing, admin).map_err(|error| failure(outgoing, &error))?;
        let answer = self
            .follow(request.limit(most), patience)
            .await
            .map_err(|error| failure(outgoing, &error))?;
        let (status, at) = (answer.status, answer.at);
        let body = answer.beginning().await;
        let body = body.map_err(|error| failure(outgoing, &error))?;
        Ok(Answer { status, body, at })
    }

    async fn follow(&self, mut request: Request, patience: Duration) -> Result<Response, Error> {
        let start = Instant::now();
        loop {
            let left = patience.saturating_sub(start.elapsed());
            let answer = self.net.send(&request.clone().timeout(left)).await?;
            let Some(next) = request.redirect(&answer, REDIRECTS) else {
                return Ok(answer);
            };
            request = next?;
        }
    }

    /// Whether an address is in the local network or that of this NAS. It is when
    /// nobody can say.
    async fn is_inside(&self, at: IpAddr) -> bool {
        let url = match at {
            IpAddr::V4(at) => format!("http://{at}/"),
            IpAddr::V6(at) => format!("http://[{at}]/"),
        };
        // Only public addresses are allowed for this purpose
        let look = self.resolver.target(Caller::System, &Purpose::Plugin, url);
        look.await.is_err()
    }
}

/// A channel acts for its owner, and nothing else of the request says whose it
/// is.
fn request(outgoing: &Outgoing, admin: bool) -> Result<Request, Error> {
    let mut request = Request::new(
        outgoing.method.clone(),
        &outgoing.url,
        Caller::Program { admin },
        Purpose::Notification,
    )?
    .untyped_body(outgoing.body.clone());
    for (name, value) in &outgoing.headers {
        request = request.header(name, value)?;
    }
    Ok(request)
}

/// Says what was tried, but not the whole address, for it can hold a secret.
fn failure(outgoing: &Outgoing, error: &Error) -> Failure {
    let (first, rest) = outgoing.method.as_str().split_at(1);
    let host = Url::parse(&outgoing.url).map(|url| url.host);
    let host = host.unwrap_or_default();
    Failure::new(format!(
        "{first}{} {}: {}",
        rest.to_lowercase(),
        lossy(&host),
        error.kind()
    ))
}
