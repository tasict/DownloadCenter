//! What the self-check says about the sandbox from inside. Everything that can
//! be seen from the NAS was looked at there already (`inspect.rs`), for this
//! run like for any other.

use dcd_sys::Exit;
use serde::Deserialize;

use crate::inspect::Flaw;
use crate::relay::PROBE_ANSWER;
use crate::request::Answer;
use crate::sandbox::Ended;

pub(crate) const NOT_STARTED: Flaw = "php did not start";
pub(crate) const NO_CURL: Flaw = "php has no curl";

/// What the loader of the C library ends with when it misses something.
const NOT_LOADED: Exit = Exit::Code(127);

/// See `probe.php`.
#[derive(Deserialize)]
struct Seen {
    curl: bool,
    /// The functions that were turned off and are still there.
    functions: Vec<String>,
    /// Without the relay, the NAS answered.
    direct: bool,
    /// What the relay answered.
    relay: String,
    /// `open_basedir` let something through, before and after an attempt to
    /// loosen it.
    outside: bool,
    loosened: bool,
    /// Places that can be written to and must not.
    writable: Vec<String>,
    /// Whether `/tmp` can.
    tmp: bool,
    /// The error of a call that the filter refuses.
    refused: i32,
}

pub(crate) fn judge(ended: &Ended) -> Result<(), Flaw> {
    let answer = ended.answer.as_ref().ok_or("answer")?;
    if answer.is_empty() && ended.exit == NOT_LOADED {
        return Err(NOT_STARTED);
    }
    let answer = Answer::read(answer).filter(|answer| answer.ok);
    let seen = answer.and_then(|answer| answer.probe).ok_or("answer")?;
    let seen: Seen = serde_json::from_value(seen).map_err(|_| "answer")?;
    const REFUSED: i32 = 1;
    let checks = [
        (seen.curl, NO_CURL),
        (seen.functions.is_empty(), "functions"),
        (!seen.direct, "network"),
        (seen.relay == PROBE_ANSWER, "relay"),
        (ended.counts.asked && ended.counts.tunnelled, "relay"),
        (!seen.outside && !seen.loosened, "open_basedir"),
        (seen.writable.is_empty() && seen.tmp, "files"),
        (seen.refused == REFUSED, "calls"),
    ];
    match checks.into_iter().find(|(holds, _)| !holds) {
        Some((_, flaw)) => Err(flaw),
        None => Ok(()),
    }
}
