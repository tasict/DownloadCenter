use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dcd_net::{Caller, ErrorKind, Net, Purpose, Request};
use dcd_trackers::{Feed, Judge, MAX_FEED_SIZE, clean, parse};

use super::flags::Flags;
use super::github::{AGENT, connect, send};
use super::need;
use crate::console::{Console, Failure, Result, write};
use crate::json;

/// Lists the trackers that newTrackon has seen working for a while, one per
/// line (https://newtrackon.com/api).
pub const NEW_TRACKON: &str = "https://newtrackon.com/api/stable";

const PATIENCE: Duration = Duration::from_secs(30);

/// Writes `trackers.json` for the site: newTrackon's list after the checks that
/// the daemon makes too, or the published one again when there is none. When
/// that cannot be had either nothing is written, and it is no error: the site
/// is still published, and the daemons keep the list they have.
pub fn write_list(flags: &Flags, console: &mut Console<'_>) -> Result<()> {
    need(&[&flags.out])?;
    let (runtime, net) = connect()?;
    let sources = Sources {
        judge: Judge::new(net.roots().clone()),
        net,
        source: &flags.source,
        previous: &flags.previous,
        now: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64,
    };
    match runtime.block_on(sources.list(console)) {
        Ok((list, from)) => {
            write(flags.out.as_ref(), list)?;
            writeln!(console.out, "{}: from {from}", flags.out)?;
        }
        Err(error) => writeln!(console.errors, "trackers.json not written: {error}")?,
    }
    Ok(())
}

/// Where a list can come from.
pub struct Sources<'a> {
    pub net: Net,
    pub judge: Judge,
    pub source: &'a str,
    /// Empty when there is none.
    pub previous: &'a str,
    pub now: i64,
}

impl<'a> Sources<'a> {
    /// The new file, and the address it was made from.
    pub async fn list(&self, console: &mut Console<'_>) -> Result<(String, &'a str)> {
        let error = match self.read_source().await {
            Ok(list) => return Ok((list, self.source)),
            Err(error) => error,
        };
        writeln!(console.errors, "{}: {error}", self.source)?;
        if self.previous.is_empty() {
            return Err(error);
        }
        match self.read_previous().await {
            Ok(list) => Ok((list, self.previous)),
            Err(other) => Err(Failure::new(format!("{error}; {}: {other}", self.previous))),
        }
    }

    async fn read_source(&self) -> Result<String> {
        let text = self.fetch(self.source).await?;
        self.file(clean(String::from_utf8_lossy(&text).split('\n')))
            .await
    }

    async fn read_previous(&self) -> Result<String> {
        self.file(parse(&self.fetch(self.previous).await?)?).await
    }

    /// The file for a list, without the names that stand for something inside a
    /// local network.
    async fn file(&self, list: Vec<String>) -> Result<String> {
        let list = self.judge.outside(list).await;
        if list.is_empty() {
            return Err(Failure::new("no usable tracker"));
        }
        json::lines(&Feed::new(list, self.now, "newtrackon"), "  ")
    }

    async fn fetch(&self, url: &str) -> Result<Vec<u8>> {
        let request = Request::get(url, Caller::System, Purpose::Project)?
            .header("User-Agent", AGENT)?
            .timeout(PATIENCE)
            .limit(MAX_FEED_SIZE as u64);
        let answer = send(&self.net, request).await?;
        if !answer.status.is_success() {
            let status = answer.status.as_u16();
            return Err(Failure::new(format!("HTTP {status}")));
        }
        answer.bytes().await.map_err(|error| match error.kind() {
            ErrorKind::TooLarge => Failure::new("too large"),
            _ => error.into(),
        })
    }
}
