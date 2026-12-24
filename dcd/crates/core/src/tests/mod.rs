//! Tests of more than one module. The cases in `tests/vectors` come from the
//! 1.x daemon.

mod answers;
mod commands;
mod driver;
mod errors;
mod findings;
mod giving;
mod old_versions;
mod queue;
mod random;
mod records;
mod scheduler;
mod settings;
mod sources;
mod sources_watch;
mod transitions;
#[path = "../../../compat/tests/vectors/mod.rs"]
pub(crate) mod vectors;

use serde_json::Value;

use crate::state::{Clock, Failure, FileMove, HandOver, Kind, Mover, State};
use crate::task::Task;

/// The time most cases were made at.
const NOW: i64 = 1_760_000_000;

/// Both clocks at `NOW` and `seconds` later.
fn at(seconds: i64) -> Clock {
    Clock {
        unix: NOW + seconds,
        steady: 1_000_000 + seconds,
    }
}

fn text(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or_else(|| panic!("no text: {value}"))
        .to_owned()
}

fn number(value: &Value) -> i64 {
    value
        .as_i64()
        .unwrap_or_else(|| panic!("no number: {value}"))
}

/// The state of that name for a task of that kind.
fn state(name: &str, kind: Kind) -> State {
    match name {
        "queued" => State::Queued,
        "metadata" => State::Metadata,
        "downloading" => State::Downloading,
        "checking" => State::Checking,
        "paused" => State::Paused,
        "seeding" => State::Seeding,
        "moving" if kind == Kind::Bt => State::Moving(Mover::Torrent(HandOver::Open)),
        "moving" => State::Moving(Mover::Files(FileMove {
            ticket: None,
            cause: crate::state::Cause::Finished,
        })),
        "done" => State::Done,
        "error" => State::Failed(Failure {
            code: "dl_1".into(),
            message: "x".into(),
        }),
        other => panic!("no state: {other}"),
    }
}

fn some_task(hash: &str, kind: Kind) -> Task {
    Task {
        hash: hash.to_owned(),
        owner: "alice".to_owned(),
        kind,
        source: match kind {
            Kind::Bt => format!("{hash}.torrent"),
            Kind::Http => format!("http://files.example/{hash}"),
            Kind::Ftp => format!("ftp://files.example/{hash}"),
        },
        name: hash.to_owned(),
        ..Task::default()
    }
}
