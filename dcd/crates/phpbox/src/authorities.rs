//! The certificate authorities of a plugin: those of the system together with
//! the list of the package, in one file. The list never takes the place of the
//! system's, so an authority the administrator added stays trusted.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use dcd_compat::encoding::base64;
use ring::digest::{SHA256, digest};

const FILE: &str = "cacert.pem";
/// Of the merged file and of each file of the system, in bytes.
const MAX: usize = 8 << 20;
const MAX_FILE: u64 = 1 << 20;

pub(crate) struct Authorities {
    system: PathBuf,
    /// Where the merged file is kept.
    folder: PathBuf,
    made_from: Mutex<Option<Sources>>,
}

/// What the file was made from. Reading more than two hundred files for every
/// search only to find them unchanged would be a waste.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Sources {
    changed: Option<(i64, i64)>,
    files: usize,
    list: Vec<u8>,
}

impl Authorities {
    pub fn new(system: &Path, folder: &Path) -> Authorities {
        Authorities {
            system: system.to_owned(),
            folder: folder.to_owned(),
            made_from: Mutex::default(),
        }
    }

    /// The merged file, `None` when the package has no list or the file cannot
    /// be written: the authorities of the system are in the sandbox anyway.
    pub fn file(&self, list: Option<&[u8]>) -> Option<PathBuf> {
        let (list, path) = (list?, self.folder.join(FILE));
        let files = self.files();
        let about = fs::metadata(&self.system).ok();
        let sources = Sources {
            changed: about.map(|about| (about.mtime(), about.mtime_nsec())),
            files: files.len(),
            list: digest(&SHA256, list).as_ref().to_vec(),
        };
        let mut made_from = self
            .made_from
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if made_from.as_ref() != Some(&sources) || !path.is_file() {
            let merged = merge(&files, list);
            *made_from = None;
            write(&path, merged?.as_bytes()).ok()?;
            *made_from = Some(sources);
        }
        Some(path)
    }

    fn files(&self) -> Vec<PathBuf> {
        let entries = fs::read_dir(&self.system).into_iter().flatten();
        let mut files: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
        files.sort();
        files
    }
}

/// Every certificate once. `None` when that is nothing, or too much.
fn merge(files: &[PathBuf], list: &[u8]) -> Option<String> {
    let mut known = HashSet::new();
    let mut merged = String::new();
    let system = files.iter().filter_map(|file| {
        let about = fs::metadata(file).ok()?;
        let fits = about.is_file() && about.len() <= MAX_FILE;
        fits.then(|| fs::read(file).ok())?
    });
    for text in system.chain([list.to_vec()]) {
        for certificate in certificates(&dcd_compat::text::lossy(&text)) {
            if known.insert(certificate.clone()) {
                merged += BEGIN;
                for (at, letter) in certificate.char_indices() {
                    if at % 64 == 0 {
                        merged.push('\n');
                    }
                    merged.push(letter);
                }
                merged.push('\n');
                merged += END;
                merged.push('\n');
            }
        }
    }
    (1..=MAX).contains(&merged.len()).then_some(merged)
}

const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
const END: &str = "-----END CERTIFICATE-----";

/// The certificates in a PEM file, without the line breaks.
fn certificates(text: &str) -> impl Iterator<Item = String> {
    let blocks = text.split(BEGIN).skip(1);
    let bodies = blocks.filter_map(|block| Some(block.split_once(END)?.0));
    let bodies = bodies.map(|body| body.split_ascii_whitespace().collect::<String>());
    // One that OpenSSL cannot read would make it refuse the whole file
    let plain = |body: &str| body.len().is_multiple_of(4) && !body.contains(['-', '_']);
    bodies.filter(move |body| {
        plain(body) && base64(body).is_some_and(|der| der.first() == Some(&0x30))
    })
}

/// For everybody to read: PHP has no rights here. Nobody else gets into the
/// folder.
fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let new = path.with_extension("new");
    let _ = fs::remove_file(&new);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o644);
    let written = options.open(&new).and_then(|mut file| {
        file.write_all(bytes)?;
        fs::rename(&new, path)
    });
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written
}
