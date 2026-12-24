//! Reads the tar archive in a package. Everything stays in memory: nothing is
//! written before the whole package has been checked, and what is written then
//! are these bytes, not another reading of the archive.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

use tar::{Archive, EntryType};

use crate::error::PackageError;

/// The files of a package together.
pub(crate) const MAX_UNPACKED: u64 = 8 << 20;
/// Files and folders in a package.
const MAX_ENTRIES: usize = 64;

/// The files of a package by their names, which are safe to be used below a
/// folder.
pub(crate) type Files = BTreeMap<String, Vec<u8>>;

pub(crate) fn read(archive: impl Read) -> Result<Files, PackageError> {
    let broken = |_| PackageError::NotPlugin;
    let mut archive = Archive::new(archive);
    let mut files = Files::new();
    let mut folders = BTreeSet::new();
    let mut total = 0u64;
    for (number, entry) in archive.entries().map_err(broken)?.enumerate() {
        let mut entry = entry.map_err(broken)?;
        if number >= MAX_ENTRIES {
            return Err(PackageError::TooManyFiles);
        }
        let raw = entry.path_bytes().into_owned();
        let name = std::str::from_utf8(&raw).ok().and_then(clean_name);
        let name = name.ok_or(PackageError::Unsafe)?;
        if files.contains_key(name) || folders.contains(name) {
            return Err(PackageError::Unsafe);
        }
        // Archives from before there was a type for folders
        let old_folder = entry.header().as_old().linkflag == [0] && raw.ends_with(b"/");
        match entry.header().entry_type() {
            EntryType::Directory => {
                folders.insert(name.to_owned());
            }
            EntryType::Regular if old_folder => {
                folders.insert(name.to_owned());
            }
            EntryType::Regular if !is_sparse(&mut entry)? => {
                let size = entry.size();
                total = total.saturating_add(size);
                if total > MAX_UNPACKED {
                    return Err(PackageError::TooLargeUnpacked);
                }
                let mut bytes = Vec::new();
                entry
                    .take(size + 1)
                    .read_to_end(&mut bytes)
                    .map_err(broken)?;
                if bytes.len() as u64 != size {
                    return Err(PackageError::NotPlugin);
                }
                files.insert(name.to_owned(), bytes);
            }
            // Links, devices and whatever else there is
            _ => return Err(PackageError::Unsafe),
        }
    }
    // A file cannot be a folder at the same time
    let above = |name: &str| {
        let cuts: Vec<usize> = name.match_indices('/').map(|(at, _)| at).collect();
        cuts.into_iter().any(|at| files.contains_key(&name[..at]))
    };
    if files.keys().any(|name| above(name)) {
        return Err(PackageError::Unsafe);
    }
    Ok(files)
}

/// Whether this is a file with holes in the form of GNU tar. Its size in the
/// archive is not the size it unpacks to, and no packer of plugins makes one.
fn is_sparse<R: Read>(entry: &mut tar::Entry<'_, R>) -> Result<bool, PackageError> {
    let Some(records) = entry
        .pax_extensions()
        .map_err(|_| PackageError::NotPlugin)?
    else {
        return Ok(false);
    };
    for record in records {
        let record = record.map_err(|_| PackageError::NotPlugin)?;
        if record.key_bytes().starts_with(b"GNU.sparse.") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A name in a package without `./` in front and `/` behind; `None` when it
/// could lead out of the folder the package is put in, or holds anything a
/// shell or a file system could understand in another way.
pub(crate) fn clean_name(name: &str) -> Option<&str> {
    let name = name.strip_prefix("./").unwrap_or(name);
    let name = name.strip_suffix('/').unwrap_or(name);
    let good = |part: &str| {
        (1..=100).contains(&part.len())
            && !matches!(part, "." | "..")
            && part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._@+- ()[]".contains(&c))
    };
    (name.len() <= 255 && name.split('/').all(good)).then_some(name)
}
