//! The keys by which servers of SFTP and SCP are known again: `ssh_known_hosts`
//! in the data folder, in the format of OpenSSH. A server that is met for the
//! first time is trusted, and its key written down; one that shows another key
//! of the same type later is not.
//!
//! dc-dl compares the keys, but never sees the file: it is sent the keys of the
//! host with each transfer. Versions up to 1.5 had libcurl read and write the
//! same file, so hosts are written the way libcurl spells them.
//!
//! Lines that cannot be read are left alone, and nothing that is there is ever
//! changed: new lines are added at the end.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv6Addr};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use dcd_compat::url::Url;
use dcd_logs::log;
use dcd_net::host_ip;
use ring::hmac;
use tokio::task::spawn_blocking;

use crate::failure::error_words;
use crate::wire::HostKey;

const PORT: u16 = 22;
/// More is not read.
const LARGEST: u64 = 16 << 20;
/// More than dc-dl takes.
const MOST: usize = 1000;

pub(crate) struct KnownHosts(Arc<Keeper>);

struct Keeper {
    path: PathBuf,
    /// Whoever adds something looks first whether it is there, and nobody else
    /// adds it in between.
    adding: Mutex<()>,
}

/// A server, as the file names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Host {
    pub name: String,
    pub port: u16,
}

impl Host {
    /// The host of a URL of SFTP or SCP in the spelling of libcurl: without
    /// percent signs, addresses in their usual form and without a zone. Capital
    /// letters stay.
    pub fn of(url: &str) -> Option<Host> {
        let url = Url::parse(url).ok()?;
        let port = match url.port() {
            "" => PORT,
            port => port.parse().ok()?,
        };
        let name = url.hostname();
        (!name.is_empty() && !name.contains(['\0', ' ', '\n', '\r', '\t', ','])).then(|| Host {
            name: spelled(&name),
            port,
        })
    }

    /// The names it can be found under, the first of which it is added with. One
    /// without a port counts for every port.
    fn names(&self, also: Option<&str>) -> Vec<String> {
        let spellings = std::iter::once(self.name.as_str()).chain(also);
        let mut names: Vec<String> = Vec::new();
        let ported = |name: &str| format!("[{name}]:{}", self.port);
        for name in spellings.clone().filter(|_| self.port != PORT) {
            names.push(ported(name));
        }
        names.extend(spellings.map(str::to_owned));
        names
    }
}

/// This host in the spelling of libcurl.
pub(crate) fn spelled(name: &str) -> String {
    let bare = name.split('%').next().unwrap_or(name);
    if let Ok(ip) = bare.parse::<Ipv6Addr>() {
        // Rust only writes the end of mapped addresses as IPv4
        return match ip.segments() {
            [0, 0, 0, 0, 0, 0, high, _] if high != 0 => {
                let [.., a, b, c, d] = ip.octets();
                format!("::{a}.{b}.{c}.{d}")
            }
            _ => ip.to_string(),
        };
    }
    match host_ip(name.strip_suffix('.').unwrap_or(name)) {
        Some(IpAddr::V4(ip)) => ip.to_string(),
        _ => name.to_owned(),
    }
}

/// A line of the file.
struct Entry<'a> {
    names: &'a str,
    kind: &'a str,
    key: &'a str,
}

impl<'a> Entry<'a> {
    fn read(line: &'a str) -> Option<Entry<'a>> {
        let mut words = line.split_ascii_whitespace();
        let (names, kind, key) = (words.next()?, words.next()?, words.next()?);
        // A comment, or a marker such as @revoked: then the names come second,
        // and nothing here knows what to do with it
        if names.starts_with(['#', '@']) {
            return None;
        }
        // The oldest form has numbers in place of a type
        let good = !kind.bytes().all(|c| c.is_ascii_digit()) && STANDARD.decode(key).is_ok();
        good.then_some(Entry { names, kind, key })
    }

    /// Whether it is about one of these names. Capital letters make no
    /// difference to a host.
    fn is_for(&self, name: &str) -> bool {
        self.names
            .split(',')
            .any(|one| match one.strip_prefix("|1|") {
                None => one.eq_ignore_ascii_case(name),
                Some(hashed) => {
                    let small = name.to_ascii_lowercase();
                    is_hash_of(hashed, name) || small != name && is_hash_of(hashed, &small)
                }
            })
    }

    fn line(&self) -> String {
        format!("{} {}", self.kind, self.key)
    }
}

/// `hashed`: a salt and the name hashed with it, both in base64.
fn is_hash_of(hashed: &str, name: &str) -> bool {
    let Some((salt, hash)) = hashed.split_once('|') else {
        return false;
    };
    let (Ok(salt), Ok(hash)) = (STANDARD.decode(salt), STANDARD.decode(hash)) else {
        return false;
    };
    let salt = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &salt);
    hmac::verify(&salt, name.as_bytes(), &hash).is_ok()
}

/// All keys of these names, those of the first name first, each in the order of
/// the file: dc-dl asks the server for one of the type that comes first.
fn keys_in(text: &str, names: &[String]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for name in names {
        for entry in text.lines().filter_map(Entry::read) {
            if keys.len() >= MOST {
                return keys;
            }
            if entry.is_for(name) {
                let key = entry.line();
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
    }
    keys
}

impl KnownHosts {
    pub fn new(path: PathBuf) -> KnownHosts {
        KnownHosts(Arc::new(Keeper {
            path,
            adding: Mutex::new(()),
        }))
    }

    /// The keys a host may show.
    pub async fn keys(&self, host: &Host) -> Vec<String> {
        let names = host.names(None);
        self.ask(move |keeper| keys_in(&read(&keeper.path), &names))
            .await
    }

    /// The keys a host may show now that it has shown one of a type of which
    /// there was none. It is written down when there still is none, also not
    /// under the name that libcurl looked for.
    pub async fn learn(&self, host: &Host, shown: &HostKey) -> Vec<String> {
        let (host, shown) = (host.clone(), shown.clone());
        self.ask(move |keeper| keeper.learn(&host, &shown)).await
    }

    async fn ask(&self, what: impl FnOnce(&Keeper) -> Vec<String> + Send + 'static) -> Vec<String> {
        let keeper = self.0.clone();
        spawn_blocking(move || what(&keeper))
            .await
            .unwrap_or_default()
    }
}

impl Keeper {
    fn learn(&self, host: &Host, shown: &HostKey) -> Vec<String> {
        let _alone = self.adding.lock().unwrap_or_else(PoisonError::into_inner);
        let names = host.names(Some(&shown.name));
        let mut keys = keys_in(&read(&self.path), &names);
        let kind = |key: &String| key.split(' ').next() == Some(&shown.kind);
        if keys.iter().any(kind) {
            return keys;
        }
        keys.push(shown.line());
        let line = format!("{} {}\n", names[0], shown.line());
        if let Err(e) = add(&self.path, &line) {
            // As it was: the download goes on, and the next one asks again
            log!(
                "url engine: the host key of {} cannot be written down: {}: {}",
                host.name,
                self.path.display(),
                error_words(&e)
            );
        }
        keys
    }
}

fn read(path: &Path) -> String {
    let mut text = Vec::new();
    // Without a file nobody is known
    let _ = File::open(path).and_then(|file| file.take(LARGEST).read_to_end(&mut text));
    String::from_utf8_lossy(&text).into_owned()
}

fn add(path: &Path, line: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut options = File::options();
    options.read(true).append(true).create(true).mode(0o600);
    let mut file = options.open(path)?;
    let mut text = line.to_owned();
    if file.seek(SeekFrom::End(0))? > 0 {
        file.seek(SeekFrom::End(-1))?;
        let mut last = [0];
        file.read_exact(&mut last)?;
        if last != *b"\n" {
            text.insert(0, '\n');
        }
    }
    file.write_all(text.as_bytes())?;
    file.sync_data()
}
