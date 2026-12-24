//! The certificate authorities as one PEM text, for the engines.
//!
//! These are the rules OpenSSL has for a CA file and a folder of certificates.
//! They differ from what [`Roots`] makes of the system's files, but an engine
//! that uses OpenSSL has always trusted by these.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use crate::Roots;

/// The first of these that exists is the system's.
const FILES: [&str; 4] = [
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/ssl/ca-bundle.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/cert.pem",
];
const FOLDER: &str = "/etc/ssl/certs";
/// A larger file in a folder of certificates is something else.
const LARGEST: u64 = 1 << 20;
const BEGIN: &[u8] = b"-----BEGIN ";
const DASHES: &[u8] = b"-----";

/// What the engines trust.
#[derive(Debug)]
pub struct Bundle {
    /// Empty when there is no certificate anywhere.
    pub pem: Vec<u8>,
    file: Option<PathBuf>,
    /// The list that comes with the package, and whether it is in there.
    list: (PathBuf, bool),
    folders: Vec<PathBuf>,
    /// How many are only in the folders.
    more: usize,
}

impl Roots {
    /// The system's authorities and the package's list. Reads the system's files
    /// anew each time.
    pub fn bundle(&self) -> Bundle {
        let env = |name| std::env::var_os(name).filter(|v: &OsString| !v.is_empty());
        let file = env("SSL_CERT_FILE").map(PathBuf::from).or_else(|| {
            let mut files = FILES.iter().map(PathBuf::from);
            files.find(|file| file.exists())
        });
        let folders = env("SSL_CERT_DIR").unwrap_or_else(|| FOLDER.into());
        Bundle::new(file, folders, self.path(), self.list())
    }
}

impl Bundle {
    /// `folders`: separated by colons.
    pub(crate) fn new(
        file: Option<PathBuf>,
        folders: OsString,
        path: &Path,
        list: Option<&[u8]>,
    ) -> Bundle {
        let folders = folders.into_vec();
        let folders = folders.split(|b| *b == b':').filter(|f| !f.is_empty());
        let mut bundle = Bundle {
            pem: Vec::new(),
            file,
            list: (path.to_owned(), list.is_some()),
            folders: folders.map(|f| OsStr::from_bytes(f).into()).collect(),
            more: 0,
        };
        // As they are, for a block can say more than its certificate
        let system = bundle.file.as_ref().and_then(|file| fs::read(file).ok());
        bundle.add(&system.unwrap_or_default());
        bundle.add(list.unwrap_or_default());
        bundle.add_folders();
        bundle
    }

    /// On a line of its own.
    fn add(&mut self, text: &[u8]) {
        if !text.is_empty() && self.pem.last().is_some_and(|last| *last != b'\n') {
            self.pem.push(b'\n');
        }
        self.pem.extend(text);
    }

    /// The certificates in the folders that are not there yet.
    fn add_folders(&mut self) {
        let mut known: HashSet<Vec<u8>> = blocks(&self.pem).map(squashed).collect();
        for folder in self.folders.clone() {
            for name in hashed(&folder) {
                let Ok(content) = read(&folder.join(name)) else {
                    continue;
                };
                for block in blocks(&content) {
                    if known.insert(squashed(block)) {
                        self.add(block);
                        self.pem.push(b'\n');
                        self.more += 1;
                    }
                }
            }
        }
    }
}

impl fmt::Display for Bundle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (path, is_used) = &self.list;
        match &self.file {
            Some(file) => write!(f, "{}", file.display())?,
            None => write!(f, "no CA file of the system")?,
        }
        if *is_used {
            write!(f, " and {}", path.display())?;
        }
        write!(f, ", {} more from ", self.more)?;
        for (n, folder) in self.folders.iter().enumerate() {
            let colon = if n > 0 { ":" } else { "" };
            write!(f, "{colon}{}", folder.display())?;
        }
        if !is_used {
            let path = path.display();
            write!(
                f,
                "; {path} cannot be read: the system's certificate authorities only"
            )?;
        }
        Ok(())
    }
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    let about = fs::metadata(path)?;
    if !about.is_file() || about.len() > LARGEST {
        return Err(io::ErrorKind::InvalidData.into());
    }
    fs::read(path)
}

/// The files by whose names OpenSSL finds certificates, in order. It never looks
/// at others in such a folder.
fn hashed(folder: &Path) -> Vec<OsString> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let names = entries.map(|entry| entry.file_name());
    let mut names: Vec<_> = names.filter(|name| is_hash(name.as_bytes())).collect();
    names.sort_unstable();
    names
}

/// Eight hexadecimal digits, a dot and a number.
fn is_hash(name: &[u8]) -> bool {
    let Some((hash, [b'.', number @ ..])) = name.split_at_checked(8) else {
        return false;
    };
    hash.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && !number.is_empty()
        && number.iter().all(u8::is_ascii_digit)
}

/// The certificates in a PEM text. Behind something broken comes nothing more.
fn blocks(pem: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = pem;
    std::iter::from_fn(move || {
        loop {
            rest = &rest[find(rest, BEGIN)?..];
            let label = &rest[BEGIN.len()..];
            let label = &label[..find(label, DASHES)?];
            let head = BEGIN.len() + label.len();
            if head > 64 {
                return None;
            }
            let end = [b"-----END ", label, DASHES].concat();
            let length = head + find(&rest[head..], &end)? + end.len();
            let block;
            (block, rest) = rest.split_at(length);
            if [&b"CERTIFICATE"[..], b"TRUSTED CERTIFICATE"].contains(&label) {
                return Some(block);
            }
        }
    })
}

fn find(text: &[u8], what: &[u8]) -> Option<usize> {
    text.windows(what.len()).position(|window| window == what)
}

/// Without what makes no difference.
fn squashed(block: &[u8]) -> Vec<u8> {
    let counts = |b: &u8| !matches!(b, b'\n' | b'\r' | b' ' | b'\t');
    block.iter().copied().filter(counts).collect()
}
