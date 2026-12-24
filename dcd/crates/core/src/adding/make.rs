//! A new task from its source and what was chosen for it. Nothing here waits or
//! looks at a disk.

use std::collections::HashSet;
use std::sync::Arc;

use dcd_store::FileRow;
use dcd_torrent::{LONGEST_PATHS, Magnet, Torrent, link, safe_name};

use super::{Choices, Folders, Found};
use crate::create::New;
use crate::options::Options;
use crate::priority::{Candidate, automatic};
use crate::selection::{Entry, missing, size, union, valid};
use crate::settings::Settings;
use crate::state::Kind;
use crate::task::{AutoRemove, Task};

/// What a task is made from.
pub(super) enum Source<'a> {
    Url {
        url: &'a str,
        kind: Kind,
        /// The choice of a proxy, empty for automatic.
        proxy: &'a str,
        /// The name of the hoster, and where it says the link leads.
        hoster: Option<(String, Found)>,
    },
    Magnet {
        link: &'a str,
        magnet: &'a Magnet,
        public: Vec<String>,
        engine: &'static str,
    },
    Torrent {
        torrent: &'a Torrent,
        /// The magnet link it was found with.
        link: Option<&'a str>,
        /// The trackers of that link.
        extra: Vec<String>,
        public: Vec<String>,
        engine: &'static str,
    },
}

/// A task that is only missing its private folder and its place in the queue.
pub(super) struct Made {
    pub task: Task,
    pub files: Vec<FileRow>,
    pub login: Option<String>,
    pub log: Vec<String>,
}

pub(super) fn task(
    hash: String,
    source: Source<'_>,
    folders: Folders,
    choices: &Choices,
    settings: Arc<Settings>,
    now: i64,
) -> Made {
    let new = New {
        hash,
        owner: choices.who.owner.clone(),
        temp_dir: folders.temp,
        move_dir: folders.move_to,
        paused: choices.paused,
        auto_remove: choices.auto_remove.clone(),
        caller: choices.caller.clone(),
        options: Options {
            guarded: choices.who.by_program,
            ..Options::default()
        },
        ..New::default()
    };
    let usual = AutoRemove::from_name(&settings.auto_remove).unwrap_or_default();
    // The coordinator says where it stands in the queue
    let create = |new: New| Task::new(new, usual, 0, now);
    match source {
        Source::Url {
            url,
            kind,
            proxy,
            hoster,
        } => of_url(url, kind, proxy, hoster, choices, new, create),
        Source::Magnet {
            link,
            magnet,
            public,
            engine,
        } => {
            let own = Vec::from_iter(magnet.trackers().map(|tracker| tracker.into_owned()));
            let mut task = create(New {
                kind: Kind::Bt,
                source: link.to_owned(),
                name: magnet.name().to_owned(),
                metadata: true,
                options: Options {
                    // Whether it is private shows when its files are known; the
                    // list is taken away again then
                    public_trackers: missing(&public, &union([&own[..]])),
                    select: choices.files.clone().unwrap_or_default(),
                    auto_prio: true,
                    magnet: link.to_owned(),
                    ..new.options.clone()
                },
                ..new
            });
            task.engine = engine.to_owned();
            Made {
                task,
                files: Vec::new(),
                login: None,
                log: vec!["Added (magnet link)".to_owned()],
            }
        }
        Source::Torrent {
            torrent,
            link,
            extra,
            public,
            engine,
        } => {
            let own = Vec::from_iter(torrent.trackers().map(|tracker| tracker.into_owned()));
            let source = match link {
                Some(link) => link.to_owned(),
                None => format!("{}.torrent", torrent.name()),
            };
            let mut task = create(New {
                kind: Kind::Bt,
                source,
                name: torrent.name().to_owned(),
                options: Options {
                    public_trackers: missing(&public, &union([&own[..], &extra])),
                    trackers: extra,
                    magnet: link.unwrap_or_default().to_owned(),
                    ..new.options.clone()
                },
                ..new
            });
            task.engine = engine.to_owned();
            task.comment = torrent.comment().to_owned();
            task.is_folder = torrent.is_folder();
            let (files, log) = add_files(&mut task, torrent, choices.files.as_deref());
            Made {
                task,
                files,
                login: None,
                log,
            }
        }
    }
}

fn of_url(
    url: &str,
    kind: Kind,
    proxy: &str,
    hoster: Option<(String, Found)>,
    choices: &Choices,
    new: New,
    create: impl Fn(New) -> Task,
) -> Made {
    let account = &choices.account;
    let mut options = Options {
        headers: choices.headers.clone(),
        out: choices.name.clone(),
        proxy: proxy.to_owned(),
        skip_cert_check: choices.skip_cert_check,
        account_mode: match account.mode.as_str() {
            "" => "auto".to_owned(),
            mode => mode.to_owned(),
        },
        account_id: account.id.clone(),
        ..new.options.clone()
    };
    let mut name = match choices.name.as_str() {
        "" => link::task_name(url),
        name => name.to_owned(),
    };
    let mut size = 0;
    if let Some((service, found)) = hoster {
        options.hoster = service;
        options.hoster_account = found.at.account;
        options.orig_url = url.to_owned();
        options.direct = found.at.url;
        options.direct_headers = found.at.headers;
        options.expires_at = found.at.expires_at;
        options.no_pages = found.at.no_pages;
        if !found.name.is_empty() {
            name = safe_name(&found.name);
            if options.out.is_empty() {
                options.out.clone_from(&name);
            }
        }
        size = found.size.max(0);
    }
    let mut task = create(New {
        kind,
        source: url.to_owned(),
        name,
        options,
        ..new
    });
    task.size = size;
    let is_typed = account.mode == "manual" && !account.user.is_empty();
    Made {
        task,
        files: Vec::new(),
        login: is_typed.then(|| format!("{}\0{}", account.user, account.password)),
        log: vec!["Added".to_owned()],
    }
}

/// Fills in what the torrent says about its files, and gives the rows for them
/// and the lines for the log.
fn add_files(
    task: &mut Task,
    torrent: &Torrent,
    choice: Option<&[i64]>,
) -> (Vec<FileRow>, Vec<String>) {
    let mut log = vec!["Added (torrent)".to_owned()];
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
    let select = valid(choice, &entries);
    task.size = match &select {
        None => torrent.size(),
        select => size(select.as_deref(), &entries),
    };
    task.files_total = entries.len() as i64;
    task.files_chosen = select.as_ref().map_or(task.files_total, |s| s.len() as i64);
    let chosen: Option<HashSet<i64>> = select.as_ref().map(|s| s.iter().copied().collect());
    let is_chosen = |index: i64| chosen.as_ref().is_none_or(|s| s.contains(&index));
    task.options.select = select.unwrap_or_default();
    if torrent.paths_length() > LONGEST_PATHS {
        return (Vec::new(), log);
    }
    let mut rows: Vec<FileRow> = torrent
        .files()
        .map(|file| FileRow {
            index: file.index as i64,
            path: file.path(),
            size: file.size,
            done: 0,
            priority: is_chosen(file.index as i64).into(),
        })
        .collect();
    let candidates: Vec<Candidate<'_>> = rows
        .iter()
        .zip(&entries)
        .map(|(row, entry)| Candidate {
            index: row.index,
            path: &row.path,
            size: row.size,
            wanted: row.priority > 0,
            pad: entry.pad,
        })
        .collect();
    if let Some((priorities, main)) = automatic(&candidates) {
        let path = main.path;
        log.push(format!("Set the largest video to high priority: {path}"));
        for row in &mut rows {
            if let Some(priority) = priorities.get(&row.index.to_string()) {
                row.priority = *priority;
            }
        }
        task.options.priorities = priorities;
    }
    (rows, log)
}
