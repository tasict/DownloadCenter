use std::collections::BTreeMap;
use std::os::fd::OwnedFd;
use std::sync::Arc;

/// A task to be added. The engine always adds it paused: whether it runs is
/// decided by the scheduler only.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Add {
    /// The id of the task. Adding it again is no error.
    pub hash: String,
    /// The addresses of a URL task, all of the same file.
    pub urls: Vec<String>,
    /// The content of a `.torrent` file, or else the magnet link.
    pub torrent: Vec<u8>,
    pub magnet: String,
    /// The folder to download a URL into. The engine does not create it.
    pub dir: String,
    /// The same for a torrent.
    pub folder: Option<Folder>,
    /// The name of the file, when the user chose one.
    pub out: String,
    pub headers: Vec<String>,
    pub user: String,
    pub password: String,
    /// The files to download, `None` for all.
    pub select: Option<Vec<i64>>,
    pub priorities: BTreeMap<i64, i64>,
    /// Check the data that is there instead of trusting the resume data.
    pub check: bool,
    /// Besides the torrent's own.
    pub trackers: Vec<String>,
    /// Bytes per second, 0 for no limit.
    pub max_down: i64,
    pub max_up: i64,
    pub seed_ratio: f64,
    /// In minutes.
    pub seed_time: i64,
    pub max_peers: i64,
    pub sequential: bool,
    /// The URL of the proxy, empty for a direct connection.
    pub proxy: String,
    /// Refuse the addresses of the NAS itself.
    pub guard: bool,
    /// Refuse a web page: the link of a file-hosting site leads to a file.
    pub no_pages: bool,
    pub skip_cert_check: bool,
    /// Resume data of the official package, to be tried first.
    pub official_resume: String,
}

/// The folder of a torrent, which nobody but root and the engine can enter.
#[derive(Clone, Debug)]
pub struct Folder {
    /// Open for reading. The folder may get another name meanwhile.
    pub opened: Arc<OwnedFd>,
    /// Where it is, to be written down and never opened. After it was renamed
    /// comes a [`Command::SetPath`].
    pub path: String,
    /// What the top folder, or the only file, is called in it. Empty: like the
    /// torrent.
    pub top: String,
    /// There are files of the user in it, under the names that the torrent gives
    /// them by the rules of `dcd-torrent`. When the engine's names are others,
    /// the answer is [`Error::Names`](crate::Error::Names), before the engine has
    /// opened anything.
    pub has_theirs: bool,
}

/// The same open folder, not one that looks the same.
impl PartialEq for Folder {
    fn eq(&self, other: &Folder) -> bool {
        Arc::ptr_eq(&self.opened, &other.opened)
            && (&self.path, &self.top, self.has_theirs)
                == (&other.path, &other.top, other.has_theirs)
    }
}

/// What came of an [`Add`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Added {
    /// The engine's name for the task.
    pub reference: String,
    /// What [`Status::uploaded`](crate::Status::uploaded) begins with, when the
    /// engine went on from what it had saved.
    pub uploaded: i64,
}

/// What an engine is asked to do with a task it has.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Resume,
    Pause,
    /// Bytes per second, 0 for no limit.
    SetLimits {
        down: i64,
        up: i64,
    },
    SetFiles {
        select: Vec<i64>,
        priorities: BTreeMap<i64, i64>,
    },
    SetSequential(bool),
    /// When seeding ends; the time is in minutes, 0 for no end.
    SetSeeding {
        ratio: f64,
        minutes: i64,
    },
    AddTrackers {
        trackers: Vec<String>,
        /// Somebody who is to be kept away from the NAS itself chose them,
        /// though the torrent may reach it.
        guard: bool,
    },
    /// In place of all it has.
    SetTrackers(Vec<String>),
    SetGuard(bool),
    /// Forget the peers that could not be reached and ask for new ones.
    RefreshPeers,
    /// Where its folder is now, see [`Folder::path`].
    SetPath(String),
    /// Only on the side of the engine; the files are the caller's business.
    /// `comes_back`: the task is added again, so what the engine has saved of it
    /// stays.
    Remove {
        comes_back: bool,
    },
}

impl Command {
    pub fn is_removal(&self) -> bool {
        matches!(self, Command::Remove { .. })
    }
}

/// Settings of a running engine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Global {
    /// Bytes per second over all tasks, 0 for no limit.
    pub max_down: i64,
    pub max_up: i64,
    pub port_from: i64,
    pub port_to: i64,
    pub dht: bool,
    pub lsd: bool,
    pub pex: bool,
    pub upnp: bool,
    pub encrypt: bool,
    pub max_conn: i64,
    pub torrent_max_conn: i64,
    /// Bytes per second.
    pub torrent_max_up: i64,
    pub seed_ratio: f64,
    pub seed_time: i64,
    /// Both empty for the engine's own identity.
    pub peer_id: String,
    pub peer_agent: String,
    pub proxy: Option<Hop>,
    pub no_proxy: String,
    pub apply_trackers: bool,
    pub apply_peers: bool,
    /// Never connect without the proxy, not even when there is none to use.
    pub force: bool,
    /// `low` or `normal`.
    pub memory_profile: String,
}

/// The proxy of an engine.
#[derive(Clone, PartialEq, Eq)]
pub struct Hop {
    pub kind: HopKind,
    pub host: String,
    pub port: i64,
    pub user: String,
    pub password: String,
    /// The proxy resolves names.
    pub remote_dns: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HopKind {
    Http,
    Socks5,
}

/// Without the login.
impl std::fmt::Debug for Hop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} {}:{}", self.kind, self.host, self.port)
    }
}
