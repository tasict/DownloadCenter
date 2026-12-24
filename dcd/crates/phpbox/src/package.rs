use std::collections::BTreeSet;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

use dcd_compat::encoding::hex;
use flate2::read::MultiGzDecoder;
use ring::digest::{SHA256, digest};

use crate::archive::{self, Files, MAX_UNPACKED, clean_name};
use crate::error::PackageError;
use crate::metadata::Metadata;
use crate::run::Plugin;
use crate::signature::{self, PublicKey};

/// The largest package, in bytes.
pub const MAX_SIZE: usize = 2 << 20;

/// The two kinds of packages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// A search module: a compressed archive with an `INFO`.
    Dlm,
    /// An add-on: an archive with an `addon.json` and a key, followed by a
    /// signature with that key.
    Addon,
}

impl Format {
    /// As it is stored.
    pub fn name(self) -> &'static str {
        match self {
            Format::Dlm => "dlm",
            Format::Addon => "addon",
        }
    }

    pub fn parse(name: &str) -> Option<Format> {
        [Format::Dlm, Format::Addon]
            .into_iter()
            .find(|format| format.name() == name)
    }
}

/// A package that has been looked through: what it says about itself, and its
/// files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub format: Format,
    pub name: String,
    /// Empty when there is none.
    pub display_name: String,
    pub description: String,
    pub version: String,
    /// The site of a module, the website of an add-on.
    pub site: String,
    /// The hosts an add-on says it asks.
    pub hosts: Vec<String>,
    /// The PHP file to load, one of the files.
    pub entry: String,
    /// The class in it.
    pub class: String,
    /// It takes a user name and a password.
    pub account: bool,
    /// The SHA-256 of the key of an add-on; empty for a module.
    pub key_fingerprint: String,
    /// The SHA-256 of the file as it was uploaded.
    pub sha256: String,
    files: Files,
}

impl Package {
    /// Reads an uploaded file with this name. Nothing of it is run.
    pub fn read(name: &str, data: &[u8]) -> Result<Package, PackageError> {
        if data.len() > MAX_SIZE {
            return Err(PackageError::TooLarge);
        }
        // Modules for download services look the same inside
        if name.to_lowercase().ends_with(".host") {
            return Err(PackageError::OnlySearch);
        }
        let package = match data.split_last_chunk::<{ signature::LENGTH }>() {
            _ if data.starts_with(b"\x1f\x8b") && data.len() > 2 => Package::module(data)?,
            Some((archive, signature)) if archive.len() > 1024 => {
                Package::addon(archive, signature)?
            }
            _ => return Err(PackageError::NotPlugin),
        };
        Ok(Package {
            sha256: hex(digest(&SHA256, data).as_ref()),
            ..package
        })
    }

    fn module(data: &[u8]) -> Result<Package, PackageError> {
        // The headers of the archive come on top of what its files may have. A
        // bomb ends here, as an archive that is cut off
        let unpacked = MultiGzDecoder::new(data).take(MAX_UNPACKED + 68 * 1024);
        let files = archive::read(unpacked)?;
        let info = files.get("INFO").ok_or_else(|| missing("INFO"))?;
        let info = Metadata::read(info, "INFO")?;
        if info.required("type", 20)? != "search" {
            return Err(PackageError::OnlySearch);
        }
        Ok(Package {
            format: Format::Dlm,
            name: info.required("name", 100)?,
            display_name: info.text("displayname", 100)?,
            description: info.text("description", 1000)?,
            version: info.text("version", 40)?,
            site: info.text("site", 500)?,
            hosts: Vec::new(),
            entry: entry(&files, "module", &info.required("module", 255)?)?,
            class: class(&info)?,
            account: info.switch("accountsupport"),
            key_fingerprint: String::new(),
            sha256: String::new(),
            files,
        })
    }

    fn addon(archive: &[u8], signature: &[u8]) -> Result<Package, PackageError> {
        let files = archive::read(archive)?;
        let get = |name: &str| files.get(name).ok_or_else(|| missing(name));
        let about = get("addon.json")?;
        let key = PublicKey::from_pem(get("addon.key")?);
        let key = key.ok_or(PackageError::Field("addon.key"))?;
        if !key.has_signed(archive, signature) {
            return Err(PackageError::Damaged);
        }
        let about = Metadata::read(about, "addon.json")?;
        let name = about.required("name", 100)?;
        about.text("author", 100)?;
        let site = about.text("website", 500)?;
        about.text("domain", 255)?;
        let class = class(&about)?;
        let entry = entry(&files, "addon", &about.required("addon", 255)?)?;
        let version = addon_version(&about.required("version", 10)?);
        let version = version.ok_or(PackageError::Field("version"))?;
        let hosts = about.list("hosts")?;
        let interfaces = about.list("interface")?;
        let known = ["ISearch", "IVerify", "IRss", "IDownload", "IPostProcess"];
        if interfaces
            .iter()
            .any(|name| !known.contains(&name.as_str()))
        {
            return Err(PackageError::Field("interface"));
        }
        let offers = |interface: &str| interfaces.iter().any(|name| name == interface);
        if !offers("ISearch") {
            return Err(PackageError::NoSearch);
        }
        Ok(Package {
            format: Format::Addon,
            name,
            display_name: String::new(),
            description: about.english("description")?,
            version,
            site,
            hosts,
            entry,
            class,
            account: offers("IVerify"),
            key_fingerprint: key.fingerprint(),
            sha256: String::new(),
            files,
        })
    }

    /// Writes the files into a new folder, which only root can enter; the
    /// sandbox makes them readable for the plugin. Whatever is in the way is an
    /// error: to replace a plugin, use another folder and rename it.
    pub fn extract(&self, folder: &Path) -> io::Result<()> {
        let make = |folder: &Path| DirBuilder::new().mode(0o700).create(folder);
        make(folder)?;
        // Those above come before those in them
        let mut folders = BTreeSet::new();
        for name in self.files.keys() {
            // Also what a mistake in reading would have let through
            clean_name(name).ok_or(io::ErrorKind::InvalidInput)?;
            folders.extend(name.match_indices('/').map(|(at, _)| &name[..at]));
        }
        for name in folders {
            make(&folder.join(name))?;
        }
        for (name, bytes) in &self.files {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true).mode(0o600);
            options.open(folder.join(name))?.write_all(bytes)?;
        }
        fs::File::open(folder)?.sync_all()
    }

    /// How to run the plugin when its files are in this folder.
    pub fn plugin(&self, folder: &Path) -> Plugin {
        Plugin {
            format: self.format,
            folder: folder.to_owned(),
            entry: self.entry.clone(),
            class: self.class.clone(),
            account: self.account,
        }
    }
}

fn missing(name: &str) -> PackageError {
    PackageError::Missing(name.to_owned())
}

/// The file to load, which the field `field` names.
fn entry(files: &Files, field: &'static str, name: &str) -> Result<String, PackageError> {
    let name = clean_name(name).ok_or(PackageError::Field(field))?;
    if !files.contains_key(name) {
        return Err(missing(name));
    }
    Ok(name.to_owned())
}

/// The class to make, with its namespace. The name becomes part of a program.
fn class(about: &Metadata) -> Result<String, PackageError> {
    let class = about.required("class", 200)?;
    let good = is_class(&class);
    good.then_some(class).ok_or(PackageError::Field("class"))
}

pub(crate) fn is_class(name: &str) -> bool {
    let letter = |c: char| c.is_ascii_alphabetic() || matches!(c, '_' | '\u{80}'..='\u{ff}');
    let good = |part: &str| {
        part.starts_with(letter) && part.chars().all(|c| letter(c) || c.is_ascii_digit())
    };
    let name = name.strip_prefix('\\').unwrap_or(name);
    name.split('\\').all(good)
}

/// `105` is 1.05.
fn addon_version(text: &str) -> Option<String> {
    let number: u32 = text.parse().ok()?;
    let good = (100..=999_999).contains(&number);
    good.then(|| format!("{}.{:02}", number / 100, number % 100))
}
