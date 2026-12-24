use serde::{Deserialize, Serialize};

/// How far the update is that is running.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// There is none.
    #[default]
    #[serde(rename = "")]
    Idle,
    Download,
    Verify,
    Backup,
    /// The installer has it; it stops this dcd.
    Install,
    Failed,
}

/// The update that is running, or the last one that failed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Job {
    pub phase: Phase,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub target: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub done: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub total: u64,
    /// Which step failed: `download`, `signature`, `hash`, `backup` or
    /// `install`.
    #[serde(skip_serializing_if = "str::is_empty")]
    pub error: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// When it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
    /// Seconds since it started, while it runs. The NAS measures them, so a
    /// page that was opened meanwhile and a browser with another clock agree.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed: Option<u64>,
}

/// How the last update went. Kept in the database, also by versions 1.x.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Last {
    pub from: String,
    pub to: String,
    pub ok: bool,
    /// Whether a backup took the place of the database.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub restored: bool,
    pub at: i64,
    /// The end of the log, when it failed.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub log: String,
}

/// A release in the settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub version: String,
    pub date: String,
    pub prerelease: bool,
    pub notes: String,
    pub url: String,
    pub schema: i64,
    pub relation: Relation,
    pub size: i64,
    pub installable: bool,
    /// Going back to it needs the database of that time.
    pub needs_restore: bool,
    /// When the backup was made that would be restored.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_at: Option<i64>,
}

/// A release compared with the version that runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Relation {
    Newer,
    Current,
    Older,
}

/// Everything the settings and the toolbar show, `GET /update`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct View {
    pub current: String,
    pub arch: String,
    pub schema: i64,
    pub auto_check: bool,
    pub prerelease: bool,
    pub skip: String,
    pub checked_at: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub check_error: String,
    /// The address of the feed when it is not the project's.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub feed: String,
    pub latest: Option<Entry>,
    pub available: bool,
    pub releases: Vec<Entry>,
    pub job: Job,
    pub last: Option<Last>,
}

#[allow(clippy::trivially_copy_pass_by_ref, reason = "serde wants it so")]
fn is_zero(n: &u64) -> bool {
    *n == 0
}
