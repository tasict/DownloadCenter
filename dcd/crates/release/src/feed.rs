use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Read};

use serde::{Deserialize, Serialize};

use crate::info::{Info, InfoError, null_is_default};
use crate::signature::PublicKey;
use crate::sums::{CheckError, Sums, check_set, hash, parse_sums};
use crate::version::{compare, is_2_or_later, is_prerelease, is_version, package_name};
use crate::{ARCHITECTURES, INFO_NAME, SIGNATURE_NAME, SUMS_NAME};

/// More than any file beside the packages has.
const SMALL: u64 = 1 << 20;

/// The layout of the feed. Installed versions read no other one.
const SCHEMA: i64 = 1;

/// A release as the site that has it describes it.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Release {
    /// Its tag, such as `v1.5.1`.
    #[serde(deserialize_with = "null_is_default")]
    pub tag_name: String,
    /// The notes.
    #[serde(deserialize_with = "null_is_default")]
    pub body: String,
    /// Not published yet.
    #[serde(deserialize_with = "null_is_default")]
    pub draft: bool,
    /// The page about it.
    #[serde(deserialize_with = "null_is_default")]
    pub html_url: String,
    /// When it was published.
    #[serde(deserialize_with = "null_is_default")]
    pub published_at: String,
    /// Its files.
    #[serde(deserialize_with = "null_is_default")]
    pub assets: Vec<Asset>,
}

/// A file of a release.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Asset {
    /// The number the site gave it.
    #[serde(deserialize_with = "null_is_default")]
    pub id: i64,
    /// Its name.
    #[serde(deserialize_with = "null_is_default")]
    pub name: String,
    /// Its size.
    #[serde(deserialize_with = "null_is_default")]
    pub size: i64,
    /// Where the release tool gets it, before it is published too.
    #[serde(deserialize_with = "null_is_default")]
    pub url: String,
    /// Where everybody gets it.
    #[serde(deserialize_with = "null_is_default")]
    pub browser_download_url: String,
}

impl Release {
    /// The file with that name.
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|asset| asset.name == name)
    }

    /// The files that a release of this version does not have.
    pub fn unexpected(&self, version: &str) -> Vec<&str> {
        let expected = manifest(version);
        let names = self.assets.iter().map(|asset| &*asset.name);
        names
            .filter(|name| !expected.iter().any(|expected| expected == name))
            .collect()
    }
}

/// The names of all files a release has: the package for each architecture,
/// the list, its signature and `release.json`.
pub fn manifest(version: &str) -> Vec<String> {
    let packages = ARCHITECTURES.iter().map(|name| package_name(version, name));
    let others = [SUMS_NAME, SIGNATURE_NAME, INFO_NAME];
    packages.chain(others.map(String::from)).collect()
}

/// Opens a file of a release for reading.
pub type Open<'a> = dyn FnMut(&Asset) -> io::Result<Box<dyn Read>> + 'a;

fn read(open: &mut Open<'_>, asset: &Asset) -> io::Result<Vec<u8>> {
    let mut content = Vec::new();
    open(asset)?.take(SMALL).read_to_end(&mut content)?;
    Ok(content)
}

/// Why a release cannot be published, or not be listed.
#[derive(Debug)]
pub enum ReleaseError {
    /// It has files that are not part of it.
    Unexpected {
        /// The tag of the release.
        tag: String,
        /// The names of the files.
        names: String,
    },
    /// It does not have the list or its signature.
    NotSigned {
        /// The tag of the release.
        tag: String,
    },
    /// It does not have a file.
    Missing {
        /// The tag of the release.
        tag: String,
        /// The name of the file.
        name: String,
    },
    /// A file has another size than the site says.
    Size {
        /// The name of the file.
        name: String,
        /// What it has.
        found: u64,
        /// What it should have.
        expected: i64,
    },
    /// A file cannot be read.
    Io(io::Error),
    /// The files are not the ones that were signed.
    Check(CheckError),
    /// `release.json` does not belong to the release.
    Info(InfoError),
}

impl fmt::Display for ReleaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReleaseError::Unexpected { tag, names } => {
                write!(
                    f,
                    "release {tag} has assets that are not part of it: {names}"
                )
            }
            ReleaseError::NotSigned { tag } => {
                write!(f, "release {tag} has no {SUMS_NAME} or {SIGNATURE_NAME}")
            }
            ReleaseError::Missing { tag, name } => write!(f, "release {tag} has no {name}"),
            ReleaseError::Size {
                name,
                found,
                expected,
            } => write!(f, "{name}: downloaded {found} bytes, expected {expected}"),
            ReleaseError::Io(error) => error.fmt(f),
            ReleaseError::Check(error) => error.fmt(f),
            ReleaseError::Info(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ReleaseError {}

impl From<io::Error> for ReleaseError {
    fn from(error: io::Error) -> ReleaseError {
        ReleaseError::Io(error)
    }
}

impl From<CheckError> for ReleaseError {
    fn from(error: CheckError) -> ReleaseError {
        ReleaseError::Check(error)
    }
}

impl From<InfoError> for ReleaseError {
    fn from(error: InfoError) -> ReleaseError {
        ReleaseError::Info(error)
    }
}

impl Release {
    fn missing(&self, name: impl Into<String>) -> ReleaseError {
        ReleaseError::Missing {
            tag: self.tag_name.clone(),
            name: name.into(),
        }
    }

    /// The list and its signature, when the release has all its files and no
    /// others: nothing else may be offered beside them.
    fn signed(&self, version: &str) -> Result<(&Asset, &Asset), ReleaseError> {
        let tag = || self.tag_name.clone();
        let unexpected = self.unexpected(version);
        if !unexpected.is_empty() {
            let names = unexpected.join(", ");
            return Err(ReleaseError::Unexpected { tag: tag(), names });
        }
        let signed = self.asset(SUMS_NAME).zip(self.asset(SIGNATURE_NAME));
        signed.ok_or_else(|| ReleaseError::NotSigned { tag: tag() })
    }
}

/// Reads all files of a release and checks them, before it is published.
/// Gives back what the signed list says.
pub fn check_release(
    release: &Release,
    version: &str,
    key: &PublicKey,
    open: &mut Open<'_>,
) -> Result<Sums, ReleaseError> {
    let (sums, signature) = release.signed(version)?;
    let info = release.asset(INFO_NAME);
    let info = info.ok_or_else(|| release.missing(INFO_NAME))?;
    let (sums, signature) = (read(open, sums)?, read(open, signature)?);
    let mut hashes = Sums::new();
    for architecture in ARCHITECTURES {
        let name = package_name(version, architecture);
        let Some(asset) = release.asset(&name) else {
            return Err(release.missing(name));
        };
        let (hash, size) = hash(open(asset)?)?;
        if i64::try_from(size) != Ok(asset.size) {
            return Err(ReleaseError::Size {
                name,
                found: size,
                expected: asset.size,
            });
        }
        hashes.insert(name, hash);
    }
    let info = read(open, info)?;
    hashes.insert(INFO_NAME.to_owned(), hash(&*info)?.0);
    let list = check_set(version, key, &sums, &signature, &hashes)?;
    check_info(version, &list, &info)?;
    Ok(list)
}

/// Checks what `release.json` says, once [`check_set`] has found that the
/// files are the ones in the list. Since 2.0.0 the list has to have it, and it
/// has to say that this version is a release.
pub fn check_info(version: &str, list: &Sums, info: &[u8]) -> Result<(), ReleaseError> {
    if is_2_or_later(version) {
        if !list.contains_key(INFO_NAME) {
            return Err(CheckError::Info.into());
        }
        Info::parse(info)?.check(version)?;
    }
    Ok(())
}

/// The index of the published releases, `updates.json`, which the site and
/// the updater read. It is only an index: nothing in it is signed, and
/// clients check the signature of a release themselves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Feed {
    /// The layout, always 1.
    #[serde(default, deserialize_with = "null_is_default")]
    pub schema: i64,
    /// When it was made.
    #[serde(default, deserialize_with = "null_is_default")]
    pub generated: String,
    /// The repository: owner and name.
    #[serde(default, deserialize_with = "null_is_default")]
    pub repo: String,
    /// The newest version that is no pre-release.
    #[serde(default)]
    pub latest: Option<String>,
    /// The newest pre-release.
    #[serde(default)]
    pub latest_prerelease: Option<String>,
    /// The releases, newest first.
    #[serde(default, deserialize_with = "null_is_default")]
    pub releases: Vec<FeedRelease>,
}

/// A release in the feed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FeedRelease {
    /// Its version.
    #[serde(deserialize_with = "null_is_default")]
    pub version: String,
    /// Its tag: the version with a `v` in front.
    #[serde(deserialize_with = "null_is_default")]
    pub tag: String,
    /// The day it was published.
    #[serde(deserialize_with = "null_is_default")]
    pub date: String,
    /// Whether it is a pre-release, which only the version decides.
    #[serde(deserialize_with = "null_is_default")]
    pub prerelease: bool,
    /// The layout of its database.
    #[serde(deserialize_with = "null_is_default")]
    pub schema: i64,
    /// The page about it.
    #[serde(deserialize_with = "null_is_default")]
    pub url: String,
    /// What is new.
    #[serde(deserialize_with = "null_is_default")]
    pub notes: String,
    /// Where the list is.
    #[serde(deserialize_with = "null_is_default")]
    pub sums_url: String,
    /// Where the signature of the list is.
    #[serde(deserialize_with = "null_is_default")]
    pub sig_url: String,
    /// The package for each architecture.
    #[serde(deserialize_with = "null_is_default")]
    pub assets: BTreeMap<String, FeedAsset>,
}

/// A package in the feed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FeedAsset {
    /// Its file name.
    #[serde(deserialize_with = "null_is_default")]
    pub name: String,
    /// Where it is.
    #[serde(deserialize_with = "null_is_default")]
    pub url: String,
    /// Its size.
    #[serde(deserialize_with = "null_is_default")]
    pub size: i64,
    /// Its SHA-256 in hexadecimal.
    #[serde(deserialize_with = "null_is_default")]
    pub sha256: String,
}

/// Why a feed cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedError {
    /// It cannot be read; what is wrong with it.
    Json(String),
    /// It has another layout.
    Schema(i64),
}

impl fmt::Display for FeedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FeedError::Json(error) => f.write_str(error),
            FeedError::Schema(schema) => write!(f, "unknown updates.json schema {schema}"),
        }
    }
}

impl std::error::Error for FeedError {}

impl Feed {
    /// Reads a feed.
    ///
    /// Entries whose version is none are dropped: it ends up in file names
    /// and in a script. What the feed says about pre-releases does not
    /// count, only the version, which the signature covers through the names
    /// of the packages.
    pub fn parse(text: &[u8]) -> Result<Feed, FeedError> {
        let feed = serde_json::from_slice(text);
        let mut feed: Feed = feed.map_err(|error| FeedError::Json(error.to_string()))?;
        if feed.schema != SCHEMA {
            return Err(FeedError::Schema(feed.schema));
        }
        feed.releases.retain(|release| is_version(&release.version));
        for release in &mut feed.releases {
            release.prerelease = is_prerelease(&release.version);
        }
        Ok(feed)
    }
}

/// Makes the feed: the published releases whose list is signed, newest first.
/// Gives back too which ones were left out, and why. `generated` is the time
/// to write into it.
pub fn build_feed(
    repo: &str,
    generated: &str,
    releases: &[Release],
    key: &PublicKey,
    open: &mut Open<'_>,
) -> (Feed, Vec<String>) {
    let (mut listed, mut left_out) = (Vec::new(), Vec::new());
    for release in releases {
        let tag = &release.tag_name;
        let version = tag.strip_prefix('v').filter(|version| is_version(version));
        let Some(version) = version.filter(|_| !release.draft) else {
            continue;
        };
        match entry(release, version, key, open) {
            Ok(entry) => listed.push(entry),
            Err(error) => left_out.push(match error {
                ReleaseError::Unexpected { names, .. } => {
                    format!("{tag}: assets that are not part of it: {names}")
                }
                ReleaseError::NotSigned { .. } => format!("{tag}: no signed {SUMS_NAME}"),
                ReleaseError::Missing { name, .. } => format!("{tag}: no {name}"),
                error => format!("{tag}: {error}"),
            }),
        }
    }
    listed.sort_by(|a, b| compare(&b.version, &a.version));
    let latest = |prerelease: bool| {
        let mut releases = listed.iter();
        let latest = releases.find(|release| release.prerelease == prerelease);
        latest.map(|release| release.version.clone())
    };
    let feed = Feed {
        schema: SCHEMA,
        generated: generated.to_owned(),
        repo: repo.to_owned(),
        latest: latest(false),
        latest_prerelease: latest(true),
        releases: listed,
    };
    (feed, left_out)
}

fn entry(
    release: &Release,
    version: &str,
    key: &PublicKey,
    open: &mut Open<'_>,
) -> Result<FeedRelease, ReleaseError> {
    let (sums, signature) = release.signed(version)?;
    let list = read(open, sums)?;
    let text = read(open, signature)?;
    key.verify(&list, &text).map_err(CheckError::from)?;
    let list = parse_sums(&list).map_err(CheckError::from)?;

    let mut info = Info::default();
    let listed = release.asset(INFO_NAME).zip(list.get(INFO_NAME));
    if let Some((asset, expected)) = listed {
        let text = read(open, asset)?;
        if hash(&*text)?.0 != *expected {
            return Err(CheckError::Info.into());
        }
        info = Info::parse(&text)?;
    }
    // Releases before 2.0.0 are listed as they always were
    if is_2_or_later(version) {
        info.check(version)?;
    }

    let mut assets = BTreeMap::new();
    let mut missing = None;
    for architecture in ARCHITECTURES {
        let name = package_name(version, architecture);
        match release.asset(&name).zip(list.get(&name)) {
            Some((asset, sha256)) => {
                let package = FeedAsset {
                    name,
                    url: asset.browser_download_url.clone(),
                    size: asset.size,
                    sha256: sha256.clone(),
                };
                assets.insert(architecture.to_owned(), package);
            }
            None => missing = Some(name),
        }
    }
    if let Some(name) = missing {
        return Err(release.missing(name));
    }
    Ok(FeedRelease {
        version: version.to_owned(),
        tag: release.tag_name.clone(),
        date: day(&release.published_at).unwrap_or_default(),
        prerelease: is_prerelease(version),
        schema: info.schema(),
        url: release.html_url.clone(),
        notes: release.body.clone(),
        sums_url: sums.browser_download_url.clone(),
        sig_url: signature.browser_download_url.clone(),
        assets,
    })
}

/// The day of a time such as `2026-11-20T23:59:59+09:00` in UTC.
fn day(time: &str) -> Option<String> {
    let number = |from: usize, digits: usize| {
        let digits = time.get(from..from + digits)?;
        let all = digits.bytes().all(|c| c.is_ascii_digit());
        digits.parse::<i64>().ok().filter(|_| all)
    };
    let is = |at: usize, c: u8| time.as_bytes().get(at) == Some(&c);
    let (mut year, mut month, mut day) = (number(0, 4)?, number(5, 2)?, number(8, 2)?);
    let (hour, minute, second) = (number(11, 2)?, number(14, 2)?, number(17, 2)?);
    let separators = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
    if !separators.iter().all(|(at, c)| is(*at, *c)) {
        return None;
    }
    let mut zone = 19;
    if is(zone, b'.') {
        let digits = time.bytes().skip(20).take_while(u8::is_ascii_digit);
        zone += 1 + digits.count();
    }
    let offset = match time.as_bytes().get(zone)? {
        b'Z' if time.len() == zone + 1 => 0,
        sign @ (b'+' | b'-') if time.len() == zone + 6 && is(zone + 3, b':') => {
            let (hours, minutes) = (number(zone + 1, 2)?, number(zone + 4, 2)?);
            if hours > 23 || minutes > 59 {
                return None;
            }
            let offset = hours * 60 + minutes;
            if *sign == b'+' { offset } else { -offset }
        }
        _ => return None,
    };
    let days = |year: i64, month: i64| match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    let real = (1..=12).contains(&month) && (1..=days(year, month)).contains(&day);
    if !real || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // The zone moves it by a day at most
    day += (hour * 60 + minute - offset).div_euclid(24 * 60);
    if day < 1 {
        month -= 1;
        if month < 1 {
            (year, month) = (year - 1, 12);
        }
        day = days(year, month);
    } else if day > days(year, month) {
        (month, day) = (month + 1, 1);
        if month > 12 {
            (year, month) = (year + 1, 1);
        }
    }
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days() {
        for (time, expected) in [
            ("2026-11-20T00:00:00Z", Some("2026-11-20")),
            ("2026-11-20T23:59:59.123456Z", Some("2026-11-20")),
            ("2026-01-01T00:30:00+01:00", Some("2025-12-31")),
            ("2026-12-31T23:30:00-01:00", Some("2027-01-01")),
            ("2024-02-28T23:30:00-01:00", Some("2024-02-29")),
            ("2025-02-28T23:30:00-01:00", Some("2025-03-01")),
            ("2024-03-01T00:30:00+01:00", Some("2024-02-29")),
            ("2025-02-29T00:00:00Z", None),
            ("2026-13-01T00:00:00Z", None),
            ("2026-00-01T00:00:00Z", None),
            ("2026-11-20T24:00:00Z", None),
            ("2026-11-20 00:00:00Z", None),
            ("2026-11-20T00:00:00", None),
            ("2026-11-20T00:00:00+0900", None),
            ("2026-11-20T00:00:00Zx", None),
            ("+026-11-20T00:00:00Z", None),
            (
                "\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}",
                None,
            ),
            ("", None),
        ] {
            assert_eq!(day(time).as_deref(), expected, "{time}");
        }
    }
}
