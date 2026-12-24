//! What happens to tasks, as channels, webhooks and the event stream hear it.

use std::time::{Duration, UNIX_EPOCH};

use dcd_store::EventRow;
use dcd_sys::LocalTime;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::task::Task;

/// Something that happened. Those about a task come from the state machine,
/// the others from the scheduler and the coordinator.
#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    Added {
        source: String,
    },
    Started,
    Completed,
    /// The data arrived in the folder it was to be moved to.
    Moved {
        path: String,
    },
    SeedingFinished {
        ratio: f64,
    },
    /// By a user, with the minutes until it goes on by itself (0: it does not).
    Paused {
        by: String,
        minutes: i64,
    },
    /// For lack of free space.
    PausedForSpace,
    Resumed {
        by: String,
    },
    Failed {
        code: String,
        message: String,
    },
    Removed {
        data_deleted: bool,
        auto: bool,
    },
    LikelyDead {
        waiting_secs: i64,
        ever_connected: bool,
        reason: &'static str,
    },
    Merged {
        source: String,
        trackers_added: i64,
    },
    /// Another torrent with the same content was added to it, by its infohash.
    SourceAdded {
        source: String,
    },
    SourceSwitched {
        from: String,
        to: String,
    },
    /// The timetable: `full`, `limited` or `off`. `by` is `schedule`, or
    /// `settings` when the timetable itself was changed.
    ScheduleChanged {
        mode: &'static str,
        by: &'static str,
    },
    QueueIdle,
    DiskLow {
        folder: String,
        free: i64,
    },
    EngineDown {
        engine: String,
        error: String,
    },
    EngineUp {
        engine: String,
    },
}

impl Notice {
    pub fn name(&self) -> &'static str {
        match self {
            Notice::Added { .. } => "task.added",
            Notice::Started => "task.started",
            Notice::Completed => "task.completed",
            Notice::Moved { .. } => "task.moved",
            Notice::SeedingFinished { .. } => "task.seeding_finished",
            Notice::Paused { .. } | Notice::PausedForSpace => "task.paused",
            Notice::Resumed { .. } => "task.resumed",
            Notice::Failed { .. } => "task.failed",
            Notice::Removed { .. } => "task.removed",
            Notice::LikelyDead { .. } => "task.likely_dead",
            Notice::Merged { .. } | Notice::SourceAdded { .. } => "task.merged",
            Notice::SourceSwitched { .. } => "task.source_switched",
            Notice::ScheduleChanged { .. } => "schedule.changed",
            Notice::QueueIdle => "queue.idle",
            Notice::DiskLow { .. } => "disk.low",
            Notice::EngineDown { .. } => "engine.down",
            Notice::EngineUp { .. } => "engine.up",
        }
    }

    /// The details, `None` when there are none. `display` turns a path of the
    /// file system into the one users see.
    pub fn data(&self, display: impl Fn(&str) -> String) -> Option<Map<String, Value>> {
        let data = match self {
            Notice::Started | Notice::Completed | Notice::QueueIdle => return None,
            Notice::Added { source } => json!({ "source": source }),
            Notice::Moved { path } => json!({ "path": display(path) }),
            Notice::SeedingFinished { ratio } => json!({ "ratio": number(*ratio) }),
            Notice::Paused { by, minutes } => json!({ "by": by, "minutes": minutes }),
            Notice::PausedForSpace => json!({ "by": "disk" }),
            Notice::Resumed { by } => json!({ "by": by }),
            Notice::Failed { code, message } => {
                json!({ "error": { "code": code, "message": message, "retryable": true } })
            }
            Notice::Removed { data_deleted, auto } => {
                json!({ "auto": auto, "data_deleted": data_deleted })
            }
            Notice::LikelyDead {
                waiting_secs,
                ever_connected,
                reason,
            } => json!({
                "ever_connected": ever_connected, "reason": reason, "waiting_secs": waiting_secs,
            }),
            Notice::Merged {
                source,
                trackers_added,
            } => {
                json!({ "source": source, "trackers_added": trackers_added })
            }
            Notice::SourceAdded { source } => json!({ "source": source, "content": true }),
            Notice::SourceSwitched { from, to } => json!({ "from": from, "to": to }),
            Notice::ScheduleChanged { mode, by } => json!({ "by": by, "mode": mode }),
            Notice::DiskLow { folder, free } => {
                json!({ "folder": display(folder), "free": free })
            }
            Notice::EngineDown { engine, error } => json!({ "engine": engine, "error": error }),
            Notice::EngineUp { engine } => json!({ "engine": engine }),
        };
        match data {
            Value::Object(data) => Some(data),
            _ => None,
        }
    }
}

/// A ratio without a fraction is written as a whole number, as it always was.
fn number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

/// An event as it is stored and sent.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EventRecord {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
    /// RFC 3339, in the time zone of the NAS.
    pub time: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub owner: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<EventTask>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Map<String, Value>>,
}

impl From<EventRow> for EventRecord {
    fn from(row: EventRow) -> EventRecord {
        // What cannot be read is left out, like in 1.5.1
        let Details { task, data } = serde_json::from_str(&row.data).unwrap_or_default();
        EventRecord {
            id: row.id,
            kind: row.kind,
            time: rfc3339(row.time),
            owner: row.owner,
            task,
            data,
        }
    }
}

impl EventRecord {
    /// The event as this user may see it, if at all. A folder without space
    /// concerns everybody, but its path can name the account of somebody else:
    /// then only the shared folder is told.
    pub fn seen_by(mut self, viewer: Viewer<'_>) -> Option<EventRecord> {
        if !is_visible(&self.kind, &self.owner, viewer) {
            return None;
        }
        if self.kind == "disk.low"
            && !viewer.admin
            && let Some(Value::String(folder)) =
                self.data.as_mut().and_then(|data| data.get_mut("folder"))
        {
            let mut parts = folder.trim_start_matches('/').split('/');
            let share = parts.next().unwrap_or_default().to_owned();
            if share != "homes" || parts.next() != Some(viewer.user) {
                *folder = share;
            }
        }
        Some(self)
    }
}

/// What the row of an event holds as JSON.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Details {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<EventTask>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Map<String, Value>>,
}

/// What the clocks here show at a Unix time.
pub(crate) fn local_time(unix: i64) -> LocalTime {
    let since = Duration::from_secs(unix.unsigned_abs());
    let time = if unix < 0 {
        UNIX_EPOCH.checked_sub(since)
    } else {
        UNIX_EPOCH.checked_add(since)
    };
    time.unwrap_or(UNIX_EPOCH).into()
}

fn rfc3339(unix: i64) -> String {
    let LocalTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
        offset,
    } = local_time(unix);
    let zone = if offset == 0 {
        "Z".to_owned()
    } else {
        let sign = if offset < 0 { '-' } else { '+' };
        let minutes = offset.abs() / 60;
        format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60)
    };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}{zone}")
}

/// The task an event is about, as it was then.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EventTask {
    pub id: String,
    pub name: String,
    /// `url`, `magnet` or `torrent`.
    pub kind: String,
    pub size: i64,
    pub folder: String,
    #[serde(rename = "duration_s")]
    pub duration: i64,
}

impl EventTask {
    /// `folder` is [`Task::final_dir`] as users see it.
    pub fn new(task: &Task, folder: String) -> EventTask {
        EventTask {
            id: task.hash.clone(),
            name: task.name.clone(),
            kind: task.public_kind().to_owned(),
            size: task.size,
            folder,
            duration: task.active_secs,
        }
    }
}

/// Who asks for events.
#[derive(Clone, Copy, Debug)]
pub struct Viewer<'a> {
    pub user: &'a str,
    pub admin: bool,
    /// An administrator who sees everybody's tasks, not only their own.
    pub all_tasks: bool,
}

/// Whether somebody may see an event of this name about something of the
/// owner, who is empty for what concerns the whole NAS.
pub fn is_visible(name: &str, owner: &str, viewer: Viewer<'_>) -> bool {
    match name {
        "engine.down" | "engine.up" | "security.token_created" | "security.token_rejected" => {
            viewer.admin
        }
        _ => owner.is_empty() || viewer.admin && viewer.all_tasks || owner == viewer.user,
    }
}
