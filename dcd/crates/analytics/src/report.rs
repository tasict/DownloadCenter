//! A report, in the form of the Measurement Protocol of Google Analytics, and
//! sending it.

use std::fmt;
use std::time::{Duration, Instant};

use dcd_compat::encoding::hex;
use dcd_compat::url::{Part, escape};
use dcd_logs::log;
use dcd_net::{Caller, Purpose, Request};
use dcd_store::Error;
use http::Method;
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Map, Value, json};

use crate::{Analytics, Counts, VERSION, names};

pub(crate) const RECEIVER: &str = "https://www.google-analytics.com/mp/collect";
/// Says what is wrong with a report, and counts nothing.
pub(crate) const CHECK: &str = "https://www.google-analytics.com/debug/mp/collect";
/// What it takes in one request.
const EVENTS: usize = 25;
const PATIENCE: Duration = Duration::from_secs(20);
const LONGEST_ANSWER: u64 = 64 << 10;

/// What reports are sent with. A build without them sends none.
#[derive(Clone, Copy)]
pub struct Keys {
    pub measurement_id: &'static str,
    pub secret: &'static str,
}

/// Why a report was not sent. The address is not in it, which has the secret.
#[derive(Debug)]
pub(crate) enum Failure {
    Net(dcd_net::Error),
    Status(u16),
    Store(Error),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Net(error) => write!(f, "send: {error}"),
            Failure::Status(status) => write!(f, "send: HTTP {status}"),
            Failure::Store(error) => error.fmt(f),
        }
    }
}

impl From<dcd_net::Error> for Failure {
    fn from(error: dcd_net::Error) -> Failure {
        Failure::Net(error)
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Failure {
        Failure::Store(error)
    }
}

/// What the log says about reports that fail: a filter for advertising refuses
/// every one of them.
#[derive(Default)]
pub(crate) struct Failures {
    /// When the log last said so, while they fail.
    said: Option<Instant>,
}

impl Failures {
    pub fn another(&mut self, why: &Failure, now: Instant) -> Option<String> {
        const AGAIN: Duration = Duration::from_secs(24 * 60 * 60);
        let line = match self.said {
            None => format!("{why} (logged again once a day while it fails)"),
            Some(said) if now.duration_since(said) >= AGAIN => format!("still failing: {why}"),
            Some(_) => return None,
        };
        self.said = Some(now);
        Some(line)
    }

    pub fn over(&mut self) -> Option<String> {
        self.said.take().map(|_| "sent again".to_owned())
    }
}

/// 32 hexadecimal digits that say nothing.
pub(crate) fn new_id() -> String {
    let mut id = [0; 16];
    // Without random numbers all such installations are one
    let _ = SystemRandom::new().fill(&mut id);
    hex(&id)
}

impl Analytics {
    /// The report, in as many requests as it takes.
    pub(crate) async fn requests(&self, counts: &Counts, now: i64) -> Result<Vec<Value>, Error> {
        let setup = &self.0.setup;
        let before = setup.store.read(|db| db.meta(VERSION)).await?;
        let before = before.unwrap_or_default();
        let state = self.state().await?;

        let event = |name: &str, more: Map<String, Value>| {
            let mut params = more;
            // Without these two it is not counted as a visit
            params.insert("engagement_time_msec".to_owned(), 1.into());
            params.insert("session_id".to_owned(), now.into());
            json!({ "name": name, "params": params })
        };
        let mut events = vec![event("heartbeat", Map::new())];
        if before.is_empty() {
            events.push(event("install", Map::new()));
        } else if before != setup.version && names::is_version(&before) {
            let from = Map::from_iter([("from_version".to_owned(), before.into())]);
            events.push(event("upgrade", from));
        }
        // One event for each number: they are told apart by `group` and `key`, as
        // the receiving side only knows a few names of its own
        let mut number = |name, group: &str, key: &str, n: i64| {
            if names::is_name(key) {
                let more = [
                    ("group", Value::from(group)),
                    ("key", key.into()),
                    ("n", n.into()),
                ];
                let more = more.map(|(name, value)| (name.to_owned(), value));
                events.push(event(name, Map::from_iter(more)));
            }
        };
        for (key, n) in counts {
            let group = names::group(key);
            if names::GROUPS.contains(&group) && *n > 0 {
                number("usage", group, key, *n);
            }
        }
        for (key, n) in &state {
            number("state", "st", key, *n);
        }

        let about = [
            ("app_version", setup.version.to_owned()),
            ("arch", setup.arch.clone()),
            ("qts_version", setup.qts.firmware().await),
            ("nas_model", setup.qts.model().await),
        ];
        let about = about.into_iter();
        let about = about.filter(|(_, value)| names::is_property(value));
        let about = about.map(|(name, value)| (name.to_owned(), json!({ "value": value })));
        let about = Value::Object(about.collect());
        let request = |events: &[Value]| {
            json!({
                "client_id": self.0.id,
                "user_properties": about,
                "events": events,
            })
        };
        Ok(events.chunks(EVENTS).map(request).collect())
    }

    /// Sends it the way notifications of the daemon itself go.
    pub(crate) async fn post(&self, request: &Value) -> Result<(), Failure> {
        let setup = &self.0.setup;
        if self.0.dry_run {
            log!("analytics (dry run): {request}");
            return Ok(());
        }
        let Some(keys) = &setup.keys else {
            return Ok(());
        };
        let to = format!(
            "{}?measurement_id={}&api_secret={}",
            self.0.receiver,
            escape(keys.measurement_id, Part::Query),
            escape(keys.secret, Part::Query)
        );
        let request = Request::new(Method::POST, to, Caller::System, Purpose::Project)?
            .header("User-Agent", format!("DownloadCenter/{}", setup.version))?
            .body("application/json", request.to_string())?
            .timeout(PATIENCE)
            .limit(LONGEST_ANSWER);
        let answer = setup.net.send(&request).await?;
        let status = answer.status;
        if self.0.debug {
            let said = answer.bytes().await.unwrap_or_default();
            log!("analytics (validation): {}", String::from_utf8_lossy(&said));
        }
        if !status.is_success() {
            return Err(Failure::Status(status.as_u16()));
        }
        Ok(())
    }
}
