//! The progress of a download on the disk: `.<name>.dcdl` beside the data, in
//! the folder of the task. Versions 0.9 to 1.5 wrote the same files and must be
//! able to read these: somebody may go back to one in the middle of a download.
//!
//! What a control file says is only as good as the data it speaks of, so it
//! never gets ahead of the disk: the data is written out first, and only pieces
//! that were complete before that are recorded.
//!
//! Everything here blocks.

use std::fs::{File, Metadata};
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use dcd_compat::json;
use dcd_engine::code;
use dcd_safefs::{Access, Create, Dir, Kind};
use serde::{Deserialize, Serialize};

use crate::failure::Failure;
use crate::plan::{MAX_SIZE, Pieces};

const SUFFIX: &str = ".dcdl";
const ARIA2: &str = ".aria2";
/// Ours holds the bits of at most 16384 pieces.
const MAX_FILE: u64 = 1 << 20;
/// aria2's also holds the pieces it was in the middle of.
const MAX_ARIA2: u64 = 16 << 20;
/// With a longer name there is no room for the name of the control file while it
/// is written, `.<name>.dcdl.tmp`: a name has 255 bytes.
const MAX_NAME: usize = 245;
/// The longest name the kernel takes.
const LONGEST: usize = 255;
/// What the data of a file with such a name is called until it is complete. No
/// control file has this name, but versions before 2.0 take it for one, and leave
/// it behind when they have downloaded the file once more.
pub(crate) const SHORT: &str = "..dcdl";

/// The name of the data in the folder of the task.
pub(crate) fn data_name(name: &str) -> &str {
    if (MAX_NAME + 1..=LONGEST).contains(&name.len()) {
        SHORT
    } else {
        name
    }
}

/// The name of the control file for the data of this name.
fn control_name(data: &str) -> String {
    format!(".{data}{SUFFIX}")
}

/// Whether this is the name of a control file, ours or aria2's. Such a file is
/// not part of what was downloaded.
pub fn is_control_file(name: &str) -> bool {
    let ours = name.starts_with('.') && name.ends_with(SUFFIX) && name != SHORT;
    ours || name.ends_with(ARIA2)
}

/// The content of a control file. The names and their order are those of 1.x.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Record {
    pub v: i64,
    #[serde(rename = "ref")]
    pub reference: String,
    pub url: String,
    /// The name of the file, also when the data is under another one for now: a
    /// 1.x version then finds no data of this name, and begins again.
    pub name: String,
    pub size: i64,
    pub piece: i64,
    pub bits: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub etag: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub modified: String,
}

/// The folder of a task as it was opened, and what is done in it.
pub(crate) struct Folder(Dir);

/// Progress that was found.
pub(crate) struct Saved {
    pub name: String,
    pub pieces: Pieces,
    pub etag: String,
    pub modified: String,
    /// The control file of aria2 it comes from, to be removed when there is one
    /// of ours.
    pub aria2: Option<String>,
}

impl Folder {
    /// Opens the folder the core prepared. Links on the way are followed only
    /// when nobody but root can have made them; what is in the folder is then
    /// opened relative to it and never through a link.
    pub fn open(path: &str) -> Result<Folder, dcd_safefs::Error> {
        Dir::open_real(Path::new(path)).map(Folder)
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    /// Opens the data file for reading and writing, making it if need be. It
    /// must be a regular file without other names, which could be anybody's.
    pub fn open_data(&self, name: &str) -> Result<File, Failure> {
        self.0
            .open_file(data_name(name), Access::ReadWrite, Create::Missing(0o664))
            .map_err(|e| match e {
                dcd_safefs::Error::OtherNames => Failure::new(
                    code::CREATE_FILE,
                    format!("{name}: the file has other names"),
                ),
                e => Failure::safefs(code::CREATE_FILE, &e),
            })
    }

    /// Opens the data file once more, only to write to it. It has to be the one
    /// that is open already.
    pub fn open_to_write(&self, name: &str, known: &File) -> Result<File, Failure> {
        let failed = |e: &std::io::Error| Failure::file(code::FILE_IO, None, e);
        let file = self
            .0
            .open_file(data_name(name), Access::Write, Create::Never)
            .map_err(|e| Failure::safefs(code::FILE_IO, &e))?;
        let same = |a: &Metadata, b: &Metadata| (a.dev(), a.ino()) == (b.dev(), b.ino());
        let (ours, theirs) = (known.metadata(), file.metadata());
        if same(
            &ours.map_err(|e| failed(&e))?,
            &theirs.map_err(|e| failed(&e))?,
        ) {
            Ok(file)
        } else {
            let what = "the data file was replaced by another one";
            Err(Failure::new(code::FILE_IO, format!("{name}: {what}")))
        }
    }

    /// Empties the data file, to begin with the first byte. The record of what
    /// was there goes first: were it left, it would speak of data that is gone.
    pub fn start_over(&self, name: &str, file: &File) -> Result<(), Failure> {
        let failed = |e: dcd_safefs::Error| Failure::safefs(code::FILE_IO, &e);
        self.remove_control(name).map_err(failed)?;
        // 1.x had the data under the long name and would empty it now. Left
        // there, it would be in the way of the complete file
        if data_name(name) != name && self.lone_file(name).is_some() {
            self.remove(name).map_err(failed)?;
        }
        file.set_len(0).map_err(|e| {
            let path = self.path().join(data_name(name));
            Failure::file(code::FILE_IO, Some(("truncate", &path)), &e)
        })
    }

    /// Removes a file or a link of this name if there is one.
    pub fn remove(&self, name: &str) -> Result<(), dcd_safefs::Error> {
        match self.0.remove_file(name) {
            Err(e) if !e.is_not_found() => Err(e),
            _ => Ok(()),
        }
    }

    pub fn remove_control(&self, name: &str) -> Result<(), dcd_safefs::Error> {
        self.remove(&control_name(data_name(name)))
    }

    /// The size of the regular file of this name, when it has no other one.
    fn lone_file(&self, name: &str) -> Option<u64> {
        let stat = self.0.lstat(name).ok()?;
        (stat.kind == Kind::File && stat.links == 1).then_some(stat.size)
    }

    /// Records the progress. It is written under another name and moved, so that
    /// there is a complete record at every moment.
    pub fn save(&self, record: &Record) -> Result<(), Failure> {
        let name = control_name(data_name(&record.name));
        let new = format!("{name}.tmp");
        let mut text = Vec::new();
        json::append(&mut text, record).map_err(|e| Failure::new(code::FILE_IO, e.to_string()))?;
        let write = || -> Result<(), dcd_safefs::Error> {
            self.remove(&new)?;
            let mut file = self.0.open_file(&new, Access::Write, Create::New(0o600))?;
            file.write_all(&text)?;
            // Else a power cut can leave an empty file in place of the last
            // good one
            file.sync_data()?;
            self.0.rename(&new, &self.0, &name)
        };
        write().map_err(|e| {
            let _ = self.remove(&new);
            Failure::safefs(code::FILE_IO, &e)
        })
    }

    /// Looks for the progress of an earlier run: a control file of ours, else
    /// one of aria2, which versions up to 0.9 used. What does not add up is not
    /// taken over; that is no error.
    pub fn load(&self, reference: &str) -> Option<Saved> {
        let names: Vec<String> = self
            .0
            .entries()
            .ok()?
            .filter_map(|name| name.ok()?.into_string().ok())
            .filter(|name| is_control_file(name))
            .collect();
        let ours = |name: &String| self.load_ours(name, reference);
        let theirs = |name: &String| self.load_aria2(name);
        names
            .iter()
            .filter(|n| n.ends_with(SUFFIX))
            .find_map(ours)
            .or_else(|| names.iter().filter(|n| n.ends_with(ARIA2)).find_map(theirs))
    }

    fn load_ours(&self, file: &str, reference: &str) -> Option<Saved> {
        let text = self.0.read_file(file, MAX_FILE).ok()?;
        let record: Record = serde_json::from_slice(&text).ok()?;
        if record.reference != reference || control_name(data_name(&record.name)) != file {
            return None;
        }
        let pieces = Pieces::saved(
            record.size.try_into().ok()?,
            record.piece.try_into().ok()?,
            &unhex(&record.bits)?,
        )?;
        self.adopt(record.name, pieces, record.etag, record.modified, None)
    }

    fn load_aria2(&self, file: &str) -> Option<Saved> {
        let data = self.0.read_file(file, MAX_ARIA2).ok()?;
        let control = Aria2::read(&data)?;
        let pieces = Pieces::saved(control.total, control.piece, control.bits)?;
        let name = file.strip_suffix(ARIA2)?;
        let (etag, modified) = (String::new(), String::new());
        self.adopt(
            name.to_owned(),
            pieces,
            etag,
            modified,
            Some(file.to_owned()),
        )
    }

    fn adopt(
        &self,
        name: String,
        pieces: Pieces,
        etag: String,
        modified: String,
        aria2: Option<String>,
    ) -> Option<Saved> {
        if name.is_empty() || name.contains(['/', '\\']) {
            return None;
        }
        // A file that ends before the last complete piece is not the one the
        // record speaks of
        let size = self.lone_file(data_name(&name))?;
        (size >= pieces.reach()).then_some(Saved {
            name,
            pieces,
            etag,
            modified,
            aria2,
        })
    }

    /// The size of a file that the official package has written from its
    /// beginning, and nobody else: whatever it holds is the start of the
    /// download. Never to be asked for a file of ours, which has holes.
    pub fn imported(&self, name: &str) -> Option<u64> {
        if name.is_empty() || name.contains(['/', '\\']) {
            return None;
        }
        let size = self
            .lone_file(name)
            .filter(|size| (1..=MAX_SIZE).contains(size))?;
        let data = data_name(name);
        if data != name {
            self.0.rename_new(name, &self.0, data).ok()?;
        }
        Some(size)
    }
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let digit = |c: u8| char::from(c).to_digit(16);
    if !text.len().is_multiple_of(2) {
        return None;
    }
    text.as_bytes()
        .as_chunks()
        .0
        .iter()
        .map(|&[high, low]| u8::try_from(digit(high)? * 16 + digit(low)?).ok())
        .collect()
}

/// What is used of an aria2 control file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Aria2<'a> {
    pub piece: u64,
    pub total: u64,
    pub bits: &'a [u8],
}

impl<'a> Aria2<'a> {
    /// Version 1 is big-endian; version 0 has the order of the processor, which
    /// is little-endian on every NAS.
    pub fn read(data: &'a [u8]) -> Option<Aria2<'a>> {
        let (version, rest) = data.split_first_chunk::<2>()?;
        let big = match u16::from_be_bytes(*version) {
            1 => true,
            0 => false,
            _ => return None,
        };
        let number = |bytes: [u8; 4]| {
            if big {
                u32::from_be_bytes(bytes)
            } else {
                u32::from_le_bytes(bytes)
            }
        };
        let (_extension, rest) = rest.split_first_chunk::<4>()?;
        let (info_hash, rest) = rest.split_first_chunk()?;
        // A torrent; those are not taken over
        if number(*info_hash) != 0 {
            return None;
        }
        let (piece, rest) = rest.split_first_chunk()?;
        let (total, rest) = rest.split_first_chunk()?;
        let (_uploaded, rest) = rest.split_first_chunk::<8>()?;
        let (length, rest) = rest.split_first_chunk()?;
        let total = if big {
            u64::from_be_bytes(*total)
        } else {
            u64::from_le_bytes(*total)
        };
        let control = Aria2 {
            piece: number(*piece).into(),
            total,
            bits: rest.get(..usize::try_from(number(*length)).ok()?)?,
        };
        let good = control.piece > 0 && (1..=MAX_SIZE).contains(&control.total);
        good.then_some(control)
    }
}
