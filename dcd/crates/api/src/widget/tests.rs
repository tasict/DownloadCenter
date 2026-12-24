#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use dcd_auth::{Kind as Via, Principal};
use dcd_core::{
    Cause, Failure, FileMove, Grant, Hold, Kind, MemoryProfile, Mover, RateHistory, Settings,
    State, Task, in_order,
};
use dcd_i18n::Language;
use serde_json::Value;

use super::document::{Desk, Size, document};
use super::{figures, language, local, low_space};
use crate::answer::Answer;
use crate::hooks::EngineKind;
use crate::vectors::{bytes, cases};

fn text(value: &Value) -> String {
    String::from_utf8_lossy(&bytes(value)).into_owned()
}

/// `None` for a state that a task cannot have here.
fn task(row: &Value) -> Option<Task> {
    let number = |name: &str| row[name].as_i64().unwrap();
    let state = match row["state"].as_str().unwrap() {
        "queued" => State::Queued,
        "metadata" => State::Metadata,
        "downloading" => State::Downloading,
        "checking" => State::Checking,
        "paused" => State::Paused,
        "seeding" => State::Seeding,
        "moving" => State::Moving(Mover::Files(FileMove {
            ticket: None,
            cause: Cause::Finished,
        })),
        "done" => State::Done,
        "error" => State::Failed(Failure {
            code: "dl_1".into(),
            message: text(&row["error_message"]),
        }),
        "other" => return None,
        name => panic!("{name}"),
    };
    let mut task = Task::default();
    task.hash = text(&row["id"]);
    task.owner = text(&row["owner"]);
    task.kind = Kind::from_name(row["kind"].as_str().unwrap());
    task.source = text(&row["source"]);
    task.name = text(&row["name"]);
    task.state = state;
    task.user_paused = row["user_paused"].as_bool().unwrap();
    task.wake_time = number("wake_time");
    task.position = number("position");
    task.size = number("size");
    task.done = number("done");
    task.up_total = number("up_total");
    task.down_total = number("down_total");
    task.finished_at = number("finished_at");
    task.live.down_rate = number("down_rate");
    if row["sched_paused"].as_bool().unwrap() {
        task.grant = Some(Grant::Hold(Hold::Schedule));
    }
    Some(task)
}

/// Byte for byte what 1.5.1 answers.
#[test]
fn documents_as_before() {
    for case in cases("widget-queue") {
        let input = &case.input;
        let word = |name: &str| input[name].as_str().unwrap();
        let user = word("user");
        let who = Principal::pretend(user, input["admin"].as_bool().unwrap(), Via::Widget);
        let mut settings = Settings::new(MemoryProfile::Normal, word("temp_dir"));
        settings.move_dir = word("move_dir").to_owned();
        settings.disk_low_mb = input["disk_low_mb"].as_i64().unwrap();
        let mode = word("schedule_mode");
        settings.schedule.enabled = !mode.is_empty();
        if !mode.is_empty() {
            for day in &mut settings.schedule.days.0 {
                *day = mode.repeat(24);
            }
        }
        let now = input["now"].as_i64().unwrap();
        let rows = input["tasks"].as_array();
        let tasks = Vec::from_iter(rows.into_iter().flatten().filter_map(task));
        let mut history = RateHistory::default();
        if let Some(rates) = input["rates_now"].as_object() {
            let rates = rates.iter().map(|(o, r)| (o.clone(), r.as_i64().unwrap()));
            history.record(now, BTreeMap::from_iter(rates));
        }
        // The names of the shares are those of the folders there
        let space = || {
            let own = format!("/share/CACHEDEV1_DATA/homes/{user}/Download");
            let (folder, space) = low_space(&settings, &who, PathBuf::from(own), |folder| {
                let free = input["free"][folder.to_str().unwrap()].as_i64();
                free.filter(|free| *free >= 0)
            })?;
            let shown = folder.to_str().unwrap().to_owned();
            let shown = shown.replace("/share/CACHEDEV1_DATA/homes/alice", "home");
            let shown = shown.replace("/share/CACHEDEV1_DATA/", "");
            Some((space, shown.replace("/share/CACHEDEV2_DATA/", "")))
        };
        let answer = document(&Desk {
            who: &who,
            language: Language::of_request(word("lang")),
            size: match word("size") {
                "s" => Size::Small,
                "m" => Size::Medium,
                _ => Size::Large,
            },
            all: word("show") == "all",
            now,
            tasks: &in_order(&tasks),
            stopped: match word("engine_down") {
                "" => None,
                "builtin" => Some(EngineKind::Urls),
                _ => Some(EngineKind::Torrents),
            },
            low_space: &space,
            phase: settings.timetable().phase(now, |_| 0),
            rates: history.sum(now, |owner| who.sees_owner(owner)),
        });
        let mut text = Vec::new();
        dcd_compat::json::append(&mut text, &answer).unwrap();
        let text = String::from_utf8(text).unwrap();
        assert_eq!(text, case.output.unwrap(), "{}", case.name);
        drop(Answer::json(&answer));
    }
}

#[test]
fn figures_as_before() {
    for case in cases("widget-format") {
        let (input, wanted) = (&case.input, case.output.unwrap());
        let number = |name: &str| input[name].as_i64();
        if let Some(bytes) = number("bytes") {
            assert_eq!(figures::size(bytes), wanted["size"], "{bytes}");
            assert_eq!(figures::speed(bytes), wanted["speed"], "{bytes}");
        } else if let Some(seconds) = number("seconds_left") {
            let left = figures::time_left(Language::ENGLISH, seconds);
            assert_eq!(left, wanted, "{seconds}");
        } else if let Some(longest) = number("max") {
            let cut = figures::cut(&text(&input["text"]), longest as usize);
            assert_eq!(cut, text(&wanted), "{}", case.name);
        } else if let (Some(now), Some(time)) = (number("now"), number("time")) {
            // They are of a clock in UTC
            if local(time).offset == 0 {
                assert_eq!(figures::clock(time, now), wanted, "{time}");
            }
        } else {
            let word = |name: &str| input[name].as_str().unwrap();
            let known = language(word("nas_lang"), word("accept_language"), word("lang"));
            assert_eq!(known.code(), wanted, "{}", case.name);
        }
    }
}
