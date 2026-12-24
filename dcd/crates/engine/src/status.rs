use serde::Serialize;

/// What an engine does with a task.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    Active,
    /// Not paused, but the engine has not started it.
    Waiting,
    #[default]
    Paused,
    /// Finished: a URL is downloaded, a torrent has seeded enough.
    Complete,
    Error,
}

/// A task as its engine sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub state: State,
    pub name: String,
    /// The bytes of the selected files.
    pub total: i64,
    pub completed: i64,
    /// Since it was added to the engine.
    pub uploaded: i64,
    pub down_rate: i64,
    pub up_rate: i64,
    pub connections: i64,
    /// Peers it knows of, connected or not, without the NAS itself.
    pub known_peers: i64,
    pub seeders: i64,
    /// The torrent says that it is private; known once its metadata is there.
    pub private: bool,
    /// Complete copies the connected peers have together, -1 for unknown.
    pub availability: f64,
    /// When a complete copy was seen last (0: unknown).
    pub last_seen_complete: i64,
    /// The torrent is announced to DHT.
    pub dht_up: bool,
    /// Peers in the latest answer of DHT, without the NAS itself.
    pub dht_peers: i64,
    pub dht_reply_at: i64,
    /// A magnet link whose file list is not there yet.
    pub is_metadata: bool,
    /// All selected data is there.
    pub seeding: bool,
    /// And all files that were selected have it, and are never written to again:
    /// they can get another name and another owner.
    pub written: bool,
    pub verifying: bool,
    /// See [`code`](crate::code).
    pub error_code: String,
    pub error_message: String,
    pub pieces: i64,
    pub piece_length: i64,
    /// The pieces that are there, hexadecimal, the first one in the highest bit.
    pub bitfield: String,
    /// Only now and then, because of its size. `None` says nothing.
    pub files: Option<Vec<File>>,
    pub comment: String,
}

/// A file of a task.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct File {
    pub index: i64,
    /// Below the folder of the task.
    pub path: String,
    pub size: i64,
    pub completed: i64,
    pub selected: bool,
    pub priority: i64,
    /// Only there to align the next file with a piece.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pad: bool,
}

/// A connected peer.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Peer {
    pub ip: String,
    pub port: i64,
    pub client: String,
    pub down_rate: i64,
    pub up_rate: i64,
    pub seeder: bool,
    pub progress: f64,
}

/// A tracker of a torrent as its announces left it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Tracker {
    pub url: String,
    pub tier: i64,
    /// An announce was answered or failed.
    pub contacted: bool,
    /// Failures in a row; 0 when the last announce was answered.
    pub fails: i64,
    /// Why it failed, or the warning of a tracker that works.
    pub message: String,
    /// -1 for unknown, like `leechers`.
    pub seeds: i64,
    pub leechers: i64,
    pub updating: bool,
}
