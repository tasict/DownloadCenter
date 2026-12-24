//! What becomes of a task of the official package. Nothing is read or written
//! here.

use std::path::Path;

use dcd_core::{AutoRemove, Entry, Error, Kind, New, Options, State, Task, size, valid};
use dcd_store::FileRow;
use dcd_torrent::link::{kind, unwrap_link, url_id};
use dcd_torrent::{LONGEST_PATHS, Magnet, Torrent, safe_name};

use crate::database::OfficialTask;

const UNSUPPORTED: &str = "Skipped an unsupported task type (QQDL / Thunder / FlashGet)";
const NO_TORRENT: &str = "Skipped a torrent task whose official .torrent file was not found";

const CALLER: &str = "Download Station";
/// Why a task is left out.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Skip {
    /// Its owner may not use Download Center, or it is there already.
    Silently,
    /// With a warning for the administrator.
    Because(String),
}

impl From<Error> for Skip {
    fn from(error: Error) -> Skip {
        match error {
            // Somebody was faster
            Error::Duplicate => Skip::Silently,
            error => Skip::Because(format!("A task failed to import: {error}")),
        }
    }
}

/// What a task downloads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Link {
    pub kind: Kind,
    /// An address, a magnet link, or the name of a `.torrent` file.
    pub source: String,
}

impl Link {
    /// `may` says whether the owner may use Download Center.
    pub fn of(task: &OfficialTask, may: bool) -> Result<Link, Skip> {
        if !may {
            return Err(Skip::Silently);
        }
        let (kind, source) = match task.kind {
            0 => (Some(Kind::Bt), task.source.clone()),
            1 => (Some(Kind::Ftp), task.source.clone()),
            2 => (Some(Kind::Http), task.source.clone()),
            3..=5 => {
                let address = unwrap_link(&task.source);
                (kind(&address).map(Kind::from_name), address)
            }
            _ => (None, String::new()),
        };
        let kind = kind.ok_or_else(|| Skip::Because(UNSUPPORTED.to_owned()))?;
        Ok(Link { kind, source })
    }

    /// The id of the task: that of its address or its torrent. `has_file` says
    /// whether the `.torrent` file is there.
    pub fn id(&self, task: &OfficialTask, has_file: bool) -> Result<String, Skip> {
        if self.kind != Kind::Bt {
            return Ok(url_id(&self.source));
        }
        if task.hash.is_empty() {
            return Err(Skip::Silently);
        }
        if has_file || task.is_complete() {
            return Ok(task.hash.clone());
        }
        // Still a magnet link: the torrent is the one that the link names
        if !self.is_magnet() {
            return Err(Skip::Because(NO_TORRENT.to_owned()));
        }
        let magnet = Magnet::parse(&self.source).map_err(|_| Error::BadMagnet)?;
        Ok(magnet.info_hash().to_owned())
    }

    /// A NAS without an engine for torrents has no task or record of one.
    pub fn needs_engine(&self, has_engine: bool) -> Result<(), Skip> {
        if self.kind == Kind::Bt && !has_engine {
            return Err(Error::NoTorrentEngine.into());
        }
        Ok(())
    }

    fn is_magnet(&self) -> bool {
        let start = self.source.get(..7);
        start.is_some_and(|start| start.eq_ignore_ascii_case("magnet:"))
    }
}

/// What there is to know about a task that is taken over.
#[derive(Clone, Debug)]
pub(crate) struct Facts<'a> {
    pub id: String,
    pub link: Link,
    /// Its `.torrent` file.
    pub torrent: Option<&'a Torrent>,
    /// The folder the official package downloads to, and the one it then moves
    /// the data to, if any. Real paths.
    pub temp: String,
    pub move_to: String,
    /// Where all downloads of a regular user go. `None` for an administrator.
    pub home: Option<String>,
    /// What there is of an incomplete task.
    pub begun: Option<Begun>,
    /// The name of the engine for torrents.
    pub engine: &'a str,
    pub now: i64,
}

/// What the official package has of an incomplete task.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Begun {
    pub folder: String,
    /// The file in there, when it is not a torrent.
    pub file: String,
    /// What the engine of the official package knew about the torrent.
    pub resume_file: String,
}

/// The task that goes on with an incomplete one, or seeds a torrent.
pub(crate) fn incomplete(task: &OfficialTask, facts: Facts<'_>) -> (Task, Vec<FileRow>) {
    let (temp_dir, move_dir) = match &facts.home {
        Some(home) => (home.clone(), String::new()),
        // Its data was moved already
        None if task.is_seeding() && facts.begun.is_none() && !facts.move_to.is_empty() => {
            (facts.move_to.clone(), String::new())
        }
        None => (facts.temp.clone(), facts.move_to.clone()),
    };
    let is_official = facts.begun.is_some();
    let begun = facts.begun.clone().unwrap_or_default();
    let new = New {
        temp_dir,
        move_dir,
        work_dir: begun.folder,
        options: Options {
            official: is_official,
            out: begun.file,
            resume_file: begun.resume_file,
            ..Options::default()
        },
        ..New::default()
    };
    taken_over(task, facts, new)
}

/// The record of a complete task, for the history.
pub(crate) fn complete(task: &OfficialTask, facts: Facts<'_>) -> (Task, Vec<FileRow>) {
    let source = &facts.link.source;
    let name = safe_name(match facts.link.kind {
        Kind::Bt => source.strip_suffix(".torrent").unwrap_or(source),
        Kind::Http | Kind::Ftp => last_part(source),
    });
    let folder = match &*facts.move_to {
        "" => &facts.temp,
        move_to => move_to,
    };
    let data_path = if name.is_empty() || folder.is_empty() {
        String::new()
    } else {
        Path::new(folder).join(&name).display().to_string()
    };
    let new = New {
        name,
        temp_dir: facts.temp.clone(),
        move_dir: facts.move_to.clone(),
        ..New::default()
    };
    let now = facts.now;
    let (mut record, files) = taken_over(task, facts, new);
    record.state = State::Done;
    record.done = record.size;
    record.data_path = data_path;
    record.removed_at = now;
    if record.finished_at == 0 {
        record.finished_at = now;
    }
    (record, files)
}

/// What is behind the last slash.
fn last_part(address: &str) -> &str {
    let address = address.trim_end_matches('/');
    address.rsplit('/').next().unwrap_or(address)
}

/// Fills in what does not depend on how far the task is.
fn taken_over(task: &OfficialTask, facts: Facts<'_>, new: New) -> (Task, Vec<FileRow>) {
    let is_torrent = facts.link.kind == Kind::Bt;
    let is_magnet = is_torrent && facts.torrent.is_none() && facts.link.is_magnet();
    let caller = match &*task.caller {
        "" => CALLER,
        caller => caller,
    };
    let new = New {
        hash: facts.id,
        owner: task.owner.clone(),
        kind: facts.link.kind,
        caller: caller.to_owned(),
        metadata: is_magnet,
        options: Options {
            // Nobody knows any more where the link is from, so it must not lead
            // to the NAS itself, not even an administrator's
            guarded: true,
            check: is_torrent,
            magnet: if is_magnet {
                facts.link.source.clone()
            } else {
                String::new()
            },
            select: task.select.clone().unwrap_or_default(),
            ..new.options
        },
        source: facts.link.source,
        ..new
    };
    let mut taken = Task::new(new, AutoRemove::Never, 0, facts.now);
    taken.imported = true;
    taken.size = task.size;
    taken.started_at = task.started_at;
    taken.finished_at = task.finished_at;
    if task.created_at > 0 {
        taken.created_at = task.created_at;
    }
    if is_torrent {
        taken.engine = facts.engine.to_owned();
    }
    let files = match facts.torrent {
        Some(torrent) => describe(&mut taken, torrent, task.select.as_deref()),
        None => Vec::new(),
    };
    (taken, files)
}

/// Adds what the `.torrent` file says.
fn describe(task: &mut Task, torrent: &Torrent, select: Option<&[i64]>) -> Vec<FileRow> {
    let entries: Vec<Entry<'_>> = torrent
        .files()
        .map(|file| Entry {
            index: file.index as i64,
            path: "",
            size: file.size,
            pad: file.is_padding,
            root: None,
        })
        .collect();
    let select = valid(select, &entries);
    if task.name.is_empty() {
        task.name = torrent.name().to_owned();
    }
    task.comment = torrent.comment().to_owned();
    task.is_folder = torrent.is_folder();
    if task.size == 0 {
        task.size = size(select.as_deref(), &entries);
    }
    task.files_total = entries.len() as i64;
    task.files_chosen = select.as_ref().map_or(entries.len(), Vec::len) as i64;
    let is_wanted = |index: i64| {
        let select = select.as_ref();
        select.is_none_or(|select| select.binary_search(&index).is_ok())
    };
    let files = if torrent.paths_length() > LONGEST_PATHS {
        Vec::new()
    } else {
        let row = |file: dcd_torrent::File<'_>| FileRow {
            index: file.index as i64,
            path: file.path(),
            size: file.size,
            done: 0,
            priority: is_wanted(file.index as i64).into(),
        };
        torrent.files().map(row).collect()
    };
    task.options.select = select.unwrap_or_default();
    files
}
