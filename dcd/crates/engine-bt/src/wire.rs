//! The messages between dcd and dc-bt, the program that downloads and seeds
//! torrents with libtorrent: what they are made of, and what a value may be.
//! `dcbt/PROTOCOL.md` describes them.
//!
//! A message is an object with one member, named after its kind. Every field is
//! there whatever its value is, and there are no others, so that nothing can be
//! left out without a word: not a guard, not the folder of a torrent. dc-bt
//! reads what strangers send, so its words are believed no more than theirs.
//!
//! How they are cut on the link is the business of `dcd_sidecar`, and what may
//! come when that of [`book`](crate::book).

use std::borrow::Cow;

use dcd_sidecar::Unfit;
use dcd_torrent::MAX_SIZE;
use serde::{Deserialize, Deserializer, Serialize};

pub(crate) const PROTOCOL: u64 = 2;
/// The longest message.
pub(crate) const LARGEST: usize = 1 << 20;
/// The largest number there is on the link.
pub(crate) const LARGEST_NUMBER: u64 = (1 << 53) - 1;
/// Bytes per second, for one torrent or for all.
pub(crate) const FASTEST: i64 = i32::MAX as i64;
/// The most pieces a torrent of libtorrent can have.
const MOST_PIECES: u64 = 1 << 21;
/// Each file is more than one value of the torrent, and libtorrent reads that
/// many of those.
const MOST_FILES: u64 = 2_000_000;
const MOST_PEERS: usize = 2000;
/// The longest path a system can open.
const LONGEST_PATH: usize = 4096;
/// What the list of files may need here. The names of a torrent are at most as
/// long as its metadata, but each path has all folders in it.
pub(crate) const LARGEST_LIST: usize = 128 << 20;
/// The longest address of a tracker, and how many of them a torrent can have:
/// dc-bt leaves out the rest.
pub(crate) const LONGEST_URL: usize = 4096;
pub(crate) const MOST_TRACKERS: u64 = 2000;
/// Of the texts that say why something failed.
const LONGEST_TEXT: usize = 512;

// --- what dcd says -----------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Say<'a> {
    /// With the state folder and the certificate authorities.
    Hello {
        protocol: u64,
    },
    Settings(&'a Settings),
    /// With the file.
    ReadFile {
        id: u64,
        infohash: &'a str,
    },
    ReadLink {
        id: u64,
        infohash: &'a str,
        magnet: &'a str,
    },
    /// With the file.
    ResumeData {
        id: u64,
    },
    /// With the folder.
    Add(&'a NewTorrent),
    Probe {
        id: u64,
        guard: bool,
    },
    /// With the file to write into.
    Info {
        id: u64,
    },
    SetRunning {
        id: u64,
        on: bool,
    },
    SetLimits {
        id: u64,
        down: i64,
        up: i64,
    },
    SetFiles {
        id: u64,
        files: &'a str,
    },
    SetSequential {
        id: u64,
        on: bool,
    },
    SetGoal {
        id: u64,
        goal: Goal,
    },
    SetTrackers {
        id: u64,
        /// In place of all it has.
        replace: bool,
        trackers: &'a [String],
        /// Not to be asked where they lead to the NAS itself.
        guarded_trackers: &'a [String],
    },
    SetGuard {
        id: u64,
        on: bool,
    },
    SetPath {
        id: u64,
        path: &'a str,
    },
    RefreshPeers {
        id: u64,
    },
    Remove {
        id: u64,
        keep_state: bool,
    },
    /// The state of a torrent that is not there goes.
    Forget {
        infohash: &'a str,
    },
    ListFiles {
        id: u64,
        from: u64,
    },
    ListPeers {
        id: u64,
    },
    ListTrackers {
        id: u64,
        from: u64,
    },
    TellAll {},
    Ping {
        number: u64,
    },
    Quit {},
}

/// All of them, each time. They hold a password, so they are never printed.
#[derive(Clone, PartialEq, Serialize)]
pub(crate) struct Settings {
    pub listen_from: i64,
    pub listen_to: i64,
    pub dht: bool,
    pub lsd: bool,
    pub pex: bool,
    pub upnp: bool,
    pub encrypt: bool,
    pub connections: i64,
    pub down: i64,
    pub up: i64,
    /// What peer ids begin with.
    pub peer_id: String,
    pub user_agent: String,
    pub memory: Memory,
    pub proxy: Option<Proxy>,
    /// Where DHT begins, `None` for the public nodes.
    pub dht_nodes: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Memory {
    Low,
    Normal,
}

#[derive(Clone, PartialEq, Serialize)]
pub(crate) struct Proxy {
    #[serde(rename = "type")]
    pub kind: ProxyKind,
    /// Empty with `force`: nothing goes out then.
    pub host: String,
    pub port: i64,
    pub user: String,
    pub password: String,
    /// The proxy looks up names.
    pub hostnames: bool,
    pub peers: bool,
    pub trackers: bool,
    pub force: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProxyKind {
    Http,
    Socks5,
}

/// A torrent that was read is to be downloaded.
#[derive(Serialize)]
pub(crate) struct NewTorrent {
    pub id: u64,
    pub resume: Resume,
    /// What the top folder, or the only file, is called: `None` for the name in
    /// the torrent.
    pub top: Option<String>,
    /// One digit for each file, or `all`.
    pub files: Cow<'static, str>,
    pub trackers: Vec<String>,
    pub guard: bool,
    pub sequential: bool,
    pub down: i64,
    pub up: i64,
    /// Connections, 0 for no limit of its own.
    pub peers: i64,
    pub goal: Goal,
    /// Where the folder is, for the state only.
    pub path: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Resume {
    /// Go on with the state that was saved.
    Saved,
    /// Look at the data in the folder.
    Check,
}

/// When a torrent has seeded enough.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Goal {
    /// At once.
    None,
    /// The ratio in millionths; 0 means that this one does not end it.
    #[serde(untagged)]
    Reached { ratio: i64, minutes: i64 },
}

// --- what dc-bt says ---------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Said {
    Settings {
        result: Applied,
    },
    Read {
        id: u64,
        result: ReadResult,
    },
    Added {
        id: u64,
        result: AddResult,
    },
    Metadata {
        id: u64,
        torrent: Summary,
    },
    Info {
        id: u64,
        result: InfoResult,
    },
    /// `done`: false when it was not, because peers are connected.
    Refreshed {
        id: u64,
        done: bool,
    },
    Removed {
        id: u64,
    },
    Forgotten {
        infohash: String,
        result: Forgot,
    },
    Changes(Changes),
    Pieces {
        id: u64,
        have: String,
    },
    Complete {
        id: u64,
        files: String,
    },
    Files(Files),
    Peers {
        id: u64,
        peers: Vec<RawPeer>,
    },
    Trackers(Trackers),
    Pong {
        number: u64,
    },
}

/// What dc-bt says about itself.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct About {
    protocol: u64,
    /// Its own version.
    pub version: String,
    pub libtorrent: String,
    ssl: String,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Applied {
    Done,
    /// Nothing was changed: one of them only counts from the start.
    Restart,
    Field(String),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReadResult {
    Torrent(Summary),
    /// The files of the link are not known.
    Magnet,
    /// It is this one.
    Other(String),
    Unreadable(String),
    Field(String),
}

/// What dc-bt read of a torrent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Summary {
    /// By dcd's numbers.
    pub files: u64,
    /// Of all of these, with those that are only padding.
    pub size: u64,
    pub pieces: u64,
    pub piece_length: u64,
    pub private: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AddResult {
    /// It is there under that number.
    Same(u64),
    /// The folder cannot be used: the number of the error.
    Folder(i32),
    Field(String),
    /// What libtorrent says.
    Engine(String),
    #[serde(untagged)]
    Done(Resumed),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Resumed {
    /// It goes on with what a state says is there.
    pub resumed: bool,
    /// What `uploaded` begins with.
    pub uploaded: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum InfoResult {
    Length(u64),
    /// Writing failed: the number of the error.
    Write(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Forgot {
    Deleted,
    /// There was none.
    None,
    Failed,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Changes {
    pub number: u64,
    /// The messages of dcd that had been worked off then.
    pub heard: u64,
    /// The rest follows.
    pub more: bool,
    pub torrents: Vec<Entry>,
}

/// How a torrent is.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    pub id: u64,
    pub state: Stage,
    pub paused: bool,
    /// It has seeded enough, and is paused because of that.
    pub goal_reached: bool,
    #[serde(deserialize_with = "or_null")]
    pub error: Option<Failure>,
    pub wanted: u64,
    pub done: u64,
    pub uploaded: u64,
    pub downloaded: u64,
    pub down: u64,
    pub up: u64,
    pub peers: u64,
    pub seeds: u64,
    pub found: u64,
    /// In thousandths.
    #[serde(deserialize_with = "or_null")]
    pub copies: Option<u64>,
    #[serde(deserialize_with = "or_null")]
    pub complete_seen: Option<u64>,
    pub dht: bool,
    pub dht_peers: u64,
    #[serde(deserialize_with = "or_null")]
    pub dht_reply: Option<u64>,
    /// How many are in `have` of the last `pieces`.
    pub pieces: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    Metadata,
    Checking,
    Downloading,
    /// All that is wanted is there.
    Finished,
    /// Everything is.
    Seeding,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Failure {
    pub text: String,
    /// What libtorrent was doing.
    pub operation: String,
    /// 0 when it is not one of the system.
    pub errno: i32,
    #[serde(deserialize_with = "or_null")]
    pub file: Option<u64>,
    /// When permission was refused: whether it can be read.
    #[serde(deserialize_with = "or_null")]
    pub access: Option<Access>,
    /// Otherwise it goes on seeding what it has.
    pub stopped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Access {
    None,
    Read,
}

/// Some of a list of files.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Files {
    pub id: u64,
    pub from: u64,
    pub total: u64,
    pub files: Vec<RawFile>,
}

/// Number, path, size, bytes whose hash was right, whether it is padding.
#[derive(Debug, Deserialize)]
pub(crate) struct RawFile(pub u64, pub String, pub u64, pub u64, pub bool);

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawPeer {
    pub ip: String,
    pub port: u16,
    pub client: String,
    pub down: u64,
    pub up: u64,
    pub seed: bool,
    /// In millionths.
    pub progress: u64,
}

/// Some of a list of trackers.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Trackers {
    pub id: u64,
    pub from: u64,
    pub total: u64,
    pub trackers: Vec<RawTracker>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawTracker {
    pub url: String,
    pub tier: u64,
    pub contacted: bool,
    pub fails: u64,
    pub message: String,
    #[serde(deserialize_with = "or_null")]
    pub seeds: Option<u64>,
    #[serde(deserialize_with = "or_null")]
    pub leechers: Option<u64>,
    pub updating: bool,
    /// The proxy cannot carry it.
    #[serde(rename = "unusable")]
    _unusable: bool,
}

/// An `Option` that has to be named: serde would take one that is missing for
/// `null`.
fn or_null<'de, D: Deserializer<'de>, T: Deserialize<'de>>(from: D) -> Result<Option<T>, D::Error> {
    Option::deserialize(from)
}

/// Reads the answer to `hello`. The protocol is judged before all the rest,
/// which may look otherwise in another one.
pub(crate) fn read_hello(message: &[u8]) -> Result<About, Unfit> {
    #[derive(Deserialize)]
    struct Any {
        hello: Protocol,
    }
    #[derive(Deserialize)]
    struct Protocol {
        protocol: u64,
        #[serde(default)]
        version: String,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Hello {
        hello: About,
    }

    let no_answer = |e: serde_json::Error| Unfit::Answer(format!("its first message: {e}"));
    let any: Any = serde_json::from_slice(message).map_err(no_answer)?;
    if any.hello.protocol != PROTOCOL {
        let short = any.hello.version.chars().take(32).collect::<String>();
        return Err(Unfit::Version(short));
    }
    let Hello { hello: about } = serde_json::from_slice(message).map_err(no_answer)?;
    if about.version.len() > 32 || about.libtorrent.len() > 32 || about.ssl.len() > 64 {
        return Err(Unfit::Answer("its first message is too long".to_owned()));
    }
    Ok(about)
}

/// Reads any other message. The error is for the log, and has nothing in it that
/// a stranger said.
pub(crate) fn read(message: &[u8]) -> Result<Said, String> {
    let said: Said = serde_json::from_slice(message).map_err(|e| {
        let kind = match e.classify() {
            serde_json::error::Category::Data => "a message that is not as it should be",
            _ => "a message that cannot be read",
        };
        kind.to_owned()
    })?;
    match said.excess() {
        None => Ok(said),
        Some(what) => Err(format!("{what} out of all bounds")),
    }
}

fn is(bad: bool, what: &'static str) -> Option<&'static str> {
    bad.then_some(what)
}

fn is_long(texts: &[&str]) -> bool {
    texts.iter().any(|text| text.len() > LONGEST_TEXT)
}

impl Said {
    /// What is longer or larger than there is any need for.
    fn excess(&self) -> Option<&'static str> {
        match self {
            Said::Settings { result } => match result {
                Applied::Field(name) => is(name.len() > 32, "the name of a field"),
                Applied::Done | Applied::Restart => None,
            },
            Said::Read { result, .. } => match result {
                ReadResult::Torrent(summary) => summary.excess(),
                ReadResult::Other(text) | ReadResult::Unreadable(text) => {
                    is(is_long(&[text]), "a text")
                }
                ReadResult::Field(name) => is(name.len() > 32, "the name of a field"),
                ReadResult::Magnet => None,
            },
            Said::Added { result, .. } => match result {
                AddResult::Folder(number) => is(!is_errno(*number), "an error"),
                AddResult::Field(name) => is(name.len() > 32, "the name of a field"),
                AddResult::Engine(text) => is(is_long(&[text]), "a text"),
                AddResult::Done(resumed) => is(resumed.uploaded > LARGEST_NUMBER, "a number"),
                AddResult::Same(_) => None,
            },
            Said::Metadata { torrent, .. } => torrent.excess(),
            Said::Info { result, .. } => match result {
                InfoResult::Write(number) => is(!is_errno(*number), "an error"),
                InfoResult::Length(length) => is(*length > LARGEST_INFO, "a length"),
            },
            Said::Forgotten { infohash, .. } => is(is_long(&[infohash]), "a text"),
            Said::Changes(changes) => changes.torrents.iter().find_map(Entry::excess),
            Said::Files(files) => is(files.total > MOST_FILES, "a list").or_else(|| {
                let bad = |file: &RawFile| file.2 > LARGEST_NUMBER || file.3 > file.2;
                is(files.files.iter().any(bad), "a file")
            }),
            Said::Peers { peers, .. } => is(peers.len() > MOST_PEERS, "a list").or_else(|| {
                let bad = |peer: &RawPeer| {
                    is_long(&[&peer.ip, &peer.client])
                        || peer.progress > 1_000_000
                        || peer.down.max(peer.up) > LARGEST_NUMBER
                };
                is(peers.iter().any(bad), "a peer")
            }),
            Said::Trackers(list) => is(list.total > MOST_TRACKERS, "a list").or_else(|| {
                let bad = list.trackers.iter().any(RawTracker::is_excessive);
                is(bad, "a tracker")
            }),
            Said::Refreshed { .. }
            | Said::Removed { .. }
            | Said::Pieces { .. }
            | Said::Complete { .. }
            | Said::Pong { .. } => None,
        }
    }
}

/// The longest info dictionary libtorrent takes from peers.
pub(crate) const LARGEST_INFO: u64 = 30 << 20;
// With the trackers and web seeds of a link, which fit into one message, it is a
// torrent that dcd can read
const _: () = assert!(LARGEST_INFO as usize + LARGEST <= MAX_SIZE);

fn is_errno(number: i32) -> bool {
    (1..=4095).contains(&number)
}

impl Summary {
    fn excess(&self) -> Option<&'static str> {
        is(self.files > MOST_FILES, "files")
            .or_else(|| is(self.pieces > MOST_PIECES, "pieces"))
            .or_else(|| is(self.size.max(self.piece_length) > LARGEST_NUMBER, "a size"))
    }
}

impl Entry {
    fn excess(&self) -> Option<&'static str> {
        let numbers = [
            self.wanted,
            self.uploaded,
            self.downloaded,
            self.down,
            self.up,
            self.peers,
            self.seeds,
            self.found,
            self.dht_peers,
            self.copies.unwrap_or(0),
            self.complete_seen.unwrap_or(0),
            self.dht_reply.unwrap_or(0),
        ];
        is(numbers.iter().any(|n| *n > LARGEST_NUMBER), "a number")
            .or_else(|| is(self.done > self.wanted, "what is done"))
            .or_else(|| {
                let error = self.error.as_ref()?;
                let bad = error.errno != 0 && !is_errno(error.errno);
                is(bad || is_long(&[&error.text, &error.operation]), "an error")
            })
    }
}

impl RawTracker {
    fn is_excessive(&self) -> bool {
        let numbers = [
            self.tier,
            self.fails,
            self.seeds.unwrap_or(0),
            self.leechers.unwrap_or(0),
        ];
        // A byte that is no text is said with three
        self.url.len() > 3 * LONGEST_URL
            || is_long(&[&self.message])
            || numbers.iter().any(|n| *n > LARGEST_NUMBER)
    }
}

/// Whether a path names something in the folder of the torrent.
pub(crate) fn stays_below(path: &str) -> bool {
    path.len() <= LONGEST_PATH
        && !path.contains('\0')
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

/// One bit for each piece, or for each file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Bits {
    /// Hexadecimal digits in lower case, the first bit is the highest one.
    text: String,
}

impl Bits {
    /// `None` when they are not exactly so many.
    pub fn parse(text: String, count: u64) -> Option<Bits> {
        let digits = usize::try_from(count.div_ceil(4)).ok()?;
        let good = |c: u8| matches!(c, b'0'..=b'9' | b'a'..=b'f');
        if text.len() != digits || !text.bytes().all(good) {
            return None;
        }
        let bits = Bits { text };
        // What is behind the last one
        let behind = (count..(digits as u64) * 4).any(|at| bits.has(at));
        (!behind).then_some(bits)
    }

    /// None of so many.
    pub fn none(count: u64) -> Bits {
        let digits = usize::try_from(count.div_ceil(4)).unwrap_or(0);
        Bits {
            text: "0".repeat(digits),
        }
    }

    pub fn has(&self, at: u64) -> bool {
        let digit = usize::try_from(at / 4)
            .ok()
            .and_then(|at| self.text.as_bytes().get(at));
        digit
            .and_then(|digit| char::from(*digit).to_digit(16))
            .is_some_and(|digit| digit & (8 >> (at % 4)) != 0)
    }

    /// How many there are.
    pub fn count(&self) -> u64 {
        let ones = |digit: char| digit.to_digit(16).map_or(0, u32::count_ones);
        self.text.chars().map(|digit| u64::from(ones(digit))).sum()
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}
