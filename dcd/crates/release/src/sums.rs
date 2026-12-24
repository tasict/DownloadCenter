use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Read};

use ring::digest;

use crate::fields::{fields, quote};
use crate::signature::{PublicKey, SignatureError};
use crate::{ARCHITECTURES, INFO_NAME, SUMS_NAME, package_name};

/// File names with their SHA-256 in hexadecimal.
pub type Sums = BTreeMap<String, String>;

/// Longer lines were never read.
const LINE: usize = 64 << 10;

/// Why a text is no list of files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SumsError {
    /// A line that is not a hash and a name; in quotes.
    Line(String),
    /// A line whose hash is not one; in quotes.
    Hash(String),
    /// A line that is too long to be one.
    TooLong,
}

impl fmt::Display for SumsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SumsError::Line(line) => write!(f, "{SUMS_NAME}: bad line {line}"),
            SumsError::Hash(line) => write!(f, "{SUMS_NAME}: bad hash in {line}"),
            SumsError::TooLong => f.write_str("bufio.Scanner: token too long"),
        }
    }
}

impl std::error::Error for SumsError {}

/// Reads the format of `sha256sum`.
pub fn parse_sums(text: &[u8]) -> Result<Sums, SumsError> {
    let mut sums = Sums::new();
    for line in text.split(|c| *c == b'\n') {
        if line.len() >= LINE {
            return Err(SumsError::TooLong);
        }
        let (parts, line) = fields(line);
        let (hash, name) = match parts[..] {
            [] => continue,
            [hash, name] if hash.len() == 64 => (hash, name),
            _ => return Err(SumsError::Line(quote(line))),
        };
        if !hash.iter().all(u8::is_ascii_hexdigit) {
            return Err(SumsError::Hash(quote(line)));
        }
        let name = name.strip_prefix(b"*").unwrap_or(name);
        let hash = String::from_utf8_lossy(hash).to_ascii_lowercase();
        sums.insert(String::from_utf8_lossy(name).into_owned(), hash);
    }
    Ok(sums)
}

/// Writes the format of `sha256sum`, sorted by name.
pub fn format_sums(sums: &Sums) -> String {
    let lines = sums.iter().map(|(name, hash)| format!("{hash}  {name}\n"));
    lines.collect()
}

/// The SHA-256 of what a reader has, in hexadecimal, and how much it was.
pub fn hash(mut content: impl Read) -> io::Result<(String, u64)> {
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut buffer = vec![0; 64 << 10];
    let mut size = 0;
    loop {
        match content.read(&mut buffer) {
            Ok(0) => return Ok((hex(hash.finish().as_ref()), size)),
            Ok(n) => {
                hash.update(&buffer[..n]);
                size += n as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Why the files of a release are not the ones that were signed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckError {
    /// The list is not signed as it has to be.
    Signature(SignatureError),
    /// The list cannot be read.
    Sums(SumsError),
    /// The list does not have this package.
    NotListed(String),
    /// This package is not there.
    Missing(String),
    /// A package is another file than the one in the list.
    Hash {
        /// Its name.
        name: String,
        /// Its SHA-256.
        found: String,
        /// The one in the list.
        expected: String,
    },
    /// `release.json` is another file than the one in the list.
    Info,
}

impl fmt::Display for CheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CheckError::Signature(error) => error.fmt(f),
            CheckError::Sums(error) => error.fmt(f),
            CheckError::NotListed(name) => write!(f, "{SUMS_NAME} does not list {name}"),
            CheckError::Missing(name) => write!(f, "{name} is missing"),
            CheckError::Hash {
                name,
                found,
                expected,
            } => write!(f, "{name}: SHA-256 {found}, {SUMS_NAME} says {expected}"),
            CheckError::Info => write!(f, "{INFO_NAME} does not match {SUMS_NAME}"),
        }
    }
}

impl std::error::Error for CheckError {}

impl From<SignatureError> for CheckError {
    fn from(error: SignatureError) -> CheckError {
        CheckError::Signature(error)
    }
}

impl From<SumsError> for CheckError {
    fn from(error: SumsError) -> CheckError {
        CheckError::Sums(error)
    }
}

/// Checks a whole release: the signature of the list, that the list has a
/// package for every architecture, and that the files are the ones in it.
/// Gives back what the list says.
pub fn check_set(
    version: &str,
    key: &PublicKey,
    sums: &[u8],
    signature: &[u8],
    hashes: &Sums,
) -> Result<Sums, CheckError> {
    key.verify(sums, signature)?;
    let list = parse_sums(sums)?;
    for architecture in ARCHITECTURES {
        let name = package_name(version, architecture);
        let Some(expected) = list.get(&name) else {
            return Err(CheckError::NotListed(name));
        };
        let Some(found) = hashes.get(&name) else {
            return Err(CheckError::Missing(name));
        };
        if found != expected {
            return Err(CheckError::Hash {
                name,
                found: found.clone(),
                expected: expected.clone(),
            });
        }
    }
    let info = list.get(INFO_NAME);
    if info.is_some() && info != hashes.get(INFO_NAME) {
        return Err(CheckError::Info);
    }
    Ok(list)
}
