//! The torrent behind a link: whoever adds the address of a `.torrent` file
//! means the torrent.

use std::time::Duration;

use dcd_compat::url::Url;
use dcd_net::{Caller, Purpose, Request, Response};
use dcd_torrent::{MAX_GIVEN, Torrent};
use tokio::time::timeout;

use super::{Adder, Choices};

/// What is read ahead of its turn. Several links are followed at the same time,
/// and what they lead to is kept until those before them are added.
pub(super) const SMALL: usize = 1 << 20;
pub(super) const LARGE: usize = MAX_GIVEN;

/// For all of it, redirects included.
const PATIENCE: Duration = Duration::from_secs(30);
const REDIRECTS: u32 = 5;

pub(super) enum Fetched {
    Torrent(Box<Torrent>),
    /// It may be one, but is larger than what was to be read.
    Large,
    /// It is something else, or cannot be fetched: then it is a download like
    /// any other, which says what is wrong.
    NoTorrent,
}

/// Whether the address is that of a `.torrent` file.
pub(super) fn may_be_torrent(link: &str) -> bool {
    let Ok(url) = Url::parse(link) else {
        return false;
    };
    let path = url.path().to_ascii_lowercase();
    matches!(url.scheme.as_str(), "http" | "https") && path.ends_with(b".torrent")
}

impl Adder {
    /// Follows a link the way its download would go.
    pub(super) async fn fetch(&self, link: &str, choices: &Choices, most: usize) -> Fetched {
        match timeout(PATIENCE, self.try_fetch(link, choices, most)).await {
            Ok(Ok(fetched)) => fetched,
            _ => Fetched::NoTorrent,
        }
    }

    async fn try_fetch(
        &self,
        link: &str,
        choices: &Choices,
        most: usize,
    ) -> Result<Fetched, dcd_net::Error> {
        let admin = choices.who.admin;
        let caller = if choices.who.by_program {
            Caller::Program { admin }
        } else {
            Caller::Session { admin }
        };
        let proxy = choices.proxy.clone();
        let request = Request::get(link, caller, Purpose::Download { proxy })?;
        // One more shows that there is more
        let request = request.timeout(PATIENCE).limit(most as u64 + 1);
        let (mut answer, _) = self.follow(request, REDIRECTS).await?;
        if answer.status != 200 {
            return Ok(Fetched::NoTorrent);
        }
        let mut data = Vec::new();
        while let Some(chunk) = answer.chunk().await? {
            if data.is_empty() && chunk.first().is_some_and(|first| *first != b'd') {
                return Ok(Fetched::NoTorrent);
            }
            data.extend_from_slice(&chunk);
            if data.len() > most {
                return Ok(Fetched::Large);
            }
        }
        // Large ones take a while
        let parsing = tokio::task::spawn_blocking(move || Torrent::parse(data));
        Ok(match parsing.await {
            Ok(Ok(torrent)) => Fetched::Torrent(Box::new(torrent)),
            _ => Fetched::NoTorrent,
        })
    }

    /// The answer after at most so many redirects, and the address it is from.
    pub(super) async fn follow(
        &self,
        mut request: Request,
        redirects: u32,
    ) -> Result<(Response, Url), dcd_net::Error> {
        loop {
            let answer = self.0.net.send(&request).await?;
            match request.redirect(&answer, redirects) {
                Some(next) => request = next?,
                None => return Ok((answer, request.url().clone())),
            }
        }
    }
}
