//! What the widget shows: a figure, a sentence, a list and a line of speeds.
//! All texts are plain text, cut to the room Deskpane has for them.

use std::cmp::Reverse;

use dcd_auth::Principal;
use dcd_core::{Mode, State, Task, TimetablePhase, ranks};
use dcd_i18n::{Language, text, translate};
use dcd_torrent::link;
use serde::Serialize;

use super::DAY;
use super::figures::{clock, cut, size, speed, time_left};
use crate::BASE;
use crate::hooks::EngineKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Size {
    Small,
    Medium,
    Large,
}

/// What it is made of.
pub(super) struct Desk<'a> {
    pub who: &'a Principal,
    pub language: Language,
    pub size: Size,
    /// Finished tasks too.
    pub all: bool,
    pub now: i64,
    /// Everybody's, in the order of the queue.
    pub tasks: &'a [&'a Task],
    /// An engine that does not run.
    pub stopped: Option<EngineKind>,
    /// What is free in a folder where that is too little, and its name.
    pub low_space: &'a dyn Fn() -> Option<(i64, String)>,
    pub phase: TimetablePhase,
    /// Bytes a second, up to now, of the tasks the user sees.
    pub rates: Vec<i64>,
}

#[derive(Serialize)]
pub(super) struct Document {
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<Figure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<Status>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    items: Vec<Item>,
    #[serde(skip_serializing_if = "Option::is_none")]
    series: Option<Series>,
    /// The page to open.
    open: String,
    /// Seconds until Deskpane asks again.
    refresh: u32,
    /// Said when the list is empty.
    empty: String,
}

#[derive(Serialize)]
struct Figure {
    text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    caption: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    progress: Option<f64>,
}

#[derive(Serialize)]
struct Status {
    level: &'static str,
    text: String,
}

#[derive(Default, Serialize)]
struct Item {
    title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    detail: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    progress: Option<f64>,
    #[serde(skip_serializing_if = "str::is_empty")]
    level: &'static str,
    #[serde(skip_serializing_if = "str::is_empty")]
    icon: &'static str,
    open: String,
}

#[derive(Serialize)]
struct Series {
    values: Vec<f64>,
    label: String,
}

/// A part of 1, to three places.
fn part(part: f64) -> f64 {
    (part * 1000.0).round() / 1000.0
}

pub(super) fn document(desk: &Desk<'_>) -> Document {
    let mut active = Vec::new();
    let mut failed = Vec::new();
    let mut waiting = Vec::new();
    let mut paused = Vec::new();
    let mut finished = Vec::new();
    let mut down = 0;
    let seen = desk.tasks.iter().filter(|t| desk.who.sees_owner(&t.owner));
    for task in seen {
        down += task.live.down_rate;
        let group = match task.state {
            State::Downloading | State::Metadata | State::Checking | State::Moving(_) => {
                &mut active
            }
            State::Failed(_) => &mut failed,
            State::Queued => &mut waiting,
            State::Paused => &mut paused,
            State::Seeding | State::Done => &mut finished,
        };
        group.push(*task);
    }
    let ranks = ranks(desk.tasks);
    let rank = |task: &Task| ranks.get(&task.hash).copied();
    waiting.sort_by_key(|task| rank(task).unwrap_or(i64::MAX));
    finished.sort_by_key(|task| Reverse(task.finished_at));
    let in_progress = active.len() + failed.len() + waiting.len() + paused.len();

    let value = (!active.is_empty() || down > 0).then(|| {
        let numbers = [active.len().to_string(), waiting.len().to_string()];
        let caption = match (active.len(), waiting.len()) {
            (0, _) => String::new(),
            (_, 0) => desk.say("{0} downloading", &[&numbers[0]]),
            _ => desk.say("{0} downloading, {1} waiting", &[&numbers[0], &numbers[1]]),
        };
        let sized = active.iter().filter(|task| task.size > 0);
        let (done, total) = sized.fold((0.0, 0.0), |(done, total), task| {
            let size = task.size as f64;
            (done + (task.done as f64).min(size), total + size)
        });
        Figure {
            text: cut(&speed(down), 16),
            caption: cut(&caption, 60),
            progress: (total > 0.0).then(|| part(done / total)),
        }
    });
    let status = desk.status(failed.len(), in_progress, finished.len());
    let series = desk.series();
    let open = match (failed.len(), active.len()) {
        (0, 0) => "#tasks",
        (0, _) => "#tasks/down",
        _ => "#tasks/error",
    };
    let empty = match in_progress + finished.len() {
        0 => "No downloads yet",
        _ => "Nothing is in progress",
    };
    let refresh = if active.is_empty() { 60 } else { 15 };

    // As many as there is room for: more are cut off
    let rows = match desk.size {
        Size::Small => 3,
        Size::Medium => 4,
        Size::Large if series.is_some() => 3,
        Size::Large => 6,
    };
    let list = active
        .into_iter()
        .chain(failed)
        .chain(waiting)
        .chain(paused);
    let finished = finished.into_iter().filter(|_| desk.all);
    let list = list.chain(finished).take(rows);
    Document {
        value,
        status: status.map(|(level, text)| Status {
            level,
            text: cut(&text, 80),
        }),
        items: list.map(|task| desk.item(task, rank(task))).collect(),
        series,
        open: format!("{BASE}/{open}"),
        refresh,
        empty: cut(&desk.say(empty, &[]), 80),
    }
}

impl Desk<'_> {
    fn say(&self, key: &str, arguments: &[&str]) -> String {
        text(self.language, key, arguments)
    }

    /// The one sentence that is worth a look, if any.
    fn status(
        &self,
        failed: usize,
        in_progress: usize,
        finished: usize,
    ) -> Option<(&'static str, String)> {
        let say = |level, key, arguments: &[&str]| Some((level, self.say(key, arguments)));
        match self.stopped.filter(|_| self.who.is_admin()) {
            Some(EngineKind::Torrents) => {
                return say("bad", "The torrent engine is not running", &[]);
            }
            Some(EngineKind::Urls) => {
                return say("bad", "The URL download engine is not running", &[]);
            }
            None => {}
        }
        match failed {
            0 => {}
            1 => return say("bad", "1 download failed", &[]),
            _ => return say("bad", "{0} downloads failed", &[&failed.to_string()]),
        }
        if let Some((free, folder)) = (self.low_space)() {
            let key = "Low on space: {0} free in {1}";
            return say("warn", key, &[&size(free), &folder]);
        }
        let next = self.phase.next.filter(|(at, _)| at - self.now <= DAY);
        let until = next.map(|(at, _)| clock(at, self.now));
        match (self.phase.mode, until) {
            (Mode::Off, Some(until)) => {
                return say("warn", "Paused by the schedule until {0}", &[&until]);
            }
            (Mode::Off, None) => return say("warn", "Paused by the schedule", &[]),
            (Mode::Limited, until) if self.size != Size::Small => {
                return match until {
                    Some(until) => say("warn", "Limited speed until {0}", &[&until]),
                    None => say("warn", "Limited speed by the schedule", &[]),
                };
            }
            _ => {}
        }
        if in_progress == 0 && finished > 0 {
            return say("ok", "All downloads finished", &[]);
        }
        None
    }

    /// In MiB a second. There is none when nothing came in.
    fn series(&self) -> Option<Series> {
        if self.size == Size::Small || self.rates.iter().all(|rate| *rate <= 0) {
            return None;
        }
        let values = self.rates.iter().map(|rate| {
            let mib = *rate as f64 / f64::from(1 << 20);
            (mib * 100.0).round() / 100.0
        });
        Some(Series {
            values: values.collect(),
            label: cut(&self.say("Download speed, last 15 minutes", &[]), 40),
        })
    }

    /// A row: the name of the task, what it is doing and how far it is.
    fn item(&self, task: &Task, rank: Option<i64>) -> Item {
        let name = match task.name.as_str() {
            "" => &link::display(&task.source),
            name => name,
        };
        let (icon, detail) = self.detail(task, rank);
        let detail = if task.owner == self.who.user() {
            detail
        } else {
            self.say("{0}: {1}", &[&task.owner, &detail])
        };
        let is_sized = task.size > 0;
        let has_progress = is_sized
            && matches!(
                task.state,
                State::Downloading | State::Checking | State::Queued | State::Paused
            );
        Item {
            title: cut(name, 120),
            detail: cut(&detail, 120),
            value: if is_sized && task.state == State::Downloading {
                format!("{}%", task.progress() as i64)
            } else {
                String::new()
            },
            progress: has_progress.then(|| (task.progress() * 10.0).round() / 1000.0),
            level: match task.state {
                State::Failed(_) => "bad",
                _ => "",
            },
            icon,
            open: format!("{BASE}/#task/{}", task.hash),
        }
    }

    fn detail(&self, task: &Task, rank: Option<i64>) -> (&'static str, String) {
        let say = |key, arguments: &[&str]| self.say(key, arguments);
        let by_schedule = || say("Paused by the schedule", &[]);
        match &task.state {
            State::Metadata => ("download", say("Getting the file list", &[])),
            State::Checking => ("refresh", say("Checking the files", &[])),
            State::Moving(_) => ("folder", say("Moving the files", &[])),
            State::Downloading => {
                let (done, all) = (size(task.done), size(task.size));
                let detail = match task.eta() {
                    _ if task.size <= 0 => say("{0} downloaded", &[&done]),
                    1.. => {
                        let left = time_left(self.language, task.eta());
                        say("{0} of {1}, {2}", &[&done, &all, &left])
                    }
                    _ => say("{0} of {1}", &[&done, &all]),
                };
                ("download", detail)
            }
            State::Failed(failure) => {
                let message = translate(self.language, &failure.message);
                let detail = match &*message {
                    "" => say("Failed", &[]),
                    message => message.to_owned(),
                };
                ("alert", detail)
            }
            State::Queued => {
                let detail = match rank {
                    _ if task.sched_paused() => by_schedule(),
                    Some(rank) => say("Waiting, #{0} in the queue", &[&rank.to_string()]),
                    None => say("Waiting", &[]),
                };
                ("clock", detail)
            }
            State::Paused => {
                let detail = if task.sched_paused() {
                    by_schedule()
                } else if task.wake_time > self.now {
                    say("Paused until {0}", &[&clock(task.wake_time, self.now)])
                } else {
                    say("Paused", &[])
                };
                ("pause", detail)
            }
            State::Seeding => {
                let ratio = format!("{:.2}", task.ratio());
                ("upload", say("Seeding, ratio {0}", &[&ratio]))
            }
            State::Done => ("check", say("Finished, {0}", &[&size(task.size)])),
        }
    }
}
