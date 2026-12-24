//! What is in a zip or a tar file, as far as its beginning tells: the rest may
//! not be downloaded yet.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::FileExt;

use dcd_compat::text::lossy;
use serde::Serialize;

/// The most entries in a list.
const ENTRIES: usize = 5000;
/// The most bytes of names in a list, as they are written into the answer. A zip
/// can have names of 64 KiB.
const NAMES: usize = 2 << 20;
/// The most that is read for the list of a tar. Its headers can say that a name
/// has gigabytes.
const HEADERS: u64 = 8 << 20;

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub name: String,
    pub size: i64,
    pub dir: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Contents {
    pub entries: Vec<Entry>,
    /// The list ends early because the names are too long.
    pub cut: bool,
}

impl Contents {
    /// Whether there is room for more.
    fn add(&mut self, entry: Entry, left: &mut usize) -> bool {
        let Some(rest) = left.checked_sub(written(&entry.name)) else {
            self.cut = true;
            return false;
        };
        *left = rest;
        self.entries.push(entry);
        self.entries.len() < ENTRIES
    }
}

/// How long a name is in the answer, where some characters become six.
fn written(name: &str) -> usize {
    let long = |b: &u8| matches!(b, 0..0x20 | b'"' | b'\\' | b'<' | b'>' | b'&');
    name.len() + 5 * name.bytes().filter(|b| long(b)).count()
}

/// The entries of a zip whose headers are in the first `length` bytes, in the
/// order of the file: its directory is at the end, which comes last.
pub fn of_zip(file: &File, length: u64) -> Contents {
    const HEADER: u64 = 30;
    let read = |at: u64, size: usize| -> Option<Vec<u8>> {
        (at.checked_add(size as u64)? <= length).then_some(())?;
        let mut bytes = vec![0; size];
        file.read_exact_at(&mut bytes, at).ok()?;
        Some(bytes)
    };
    let mut contents = Contents::default();
    let (mut at, mut left) = (0_u64, NAMES);
    while let Some(header) = read(at, HEADER as usize) {
        let short = |at: usize| u16::from_le_bytes([header[at], header[at + 1]]);
        let long = |at: usize| u32::from(short(at)) | u32::from(short(at + 2)) << 16;
        if long(0) != 0x0403_4b50 {
            break;
        }
        let (packed, size) = (long(18), long(22));
        let Some(name) = read(at + HEADER, short(26).into()) else {
            break;
        };
        let entry = Entry {
            size: size.into(),
            dir: name.ends_with(b"/"),
            name: lossy(&name).into_owned(),
        };
        // Sizes that follow the data do not say where the next entry is
        let is_streamed = short(6) & 8 != 0 && packed == 0;
        if !contents.add(entry, &mut left) || is_streamed {
            break;
        }
        at += HEADER + u64::from(short(26)) + u64::from(short(28)) + u64::from(packed);
    }
    contents
}

/// The entries of a tar whose headers are in the first `length` bytes.
pub fn of_tar(file: &File, length: u64) -> Contents {
    let beginning = Beginning {
        file,
        length,
        at: 0,
        left: HEADERS,
    };
    let mut contents = Contents::default();
    let mut left = NAMES;
    let mut archive = tar::Archive::new(beginning);
    let Ok(entries) = archive.entries_with_seek() else {
        return contents;
    };
    for entry in entries {
        let Ok(entry) = entry else { break };
        let kind = entry.header().entry_type();
        // Nothing follows the header of the others
        let has_data = !(kind.is_dir()
            || kind.is_symlink()
            || kind.is_hard_link()
            || kind.is_character_special()
            || kind.is_block_special()
            || kind.is_fifo());
        let entry = Entry {
            name: lossy(&entry.path_bytes()).into_owned(),
            size: if has_data { entry.size() as i64 } else { 0 },
            dir: kind.is_dir(),
        };
        if !contents.add(entry, &mut left) {
            break;
        }
    }
    contents
}

/// The beginning of a file, of which only so much is read.
struct Beginning<'a> {
    file: &'a File,
    length: u64,
    at: u64,
    left: u64,
}

impl Read for Beginning<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let there = self.length.saturating_sub(self.at);
        if there > 0 && self.left == 0 {
            return Err(io::Error::other("too much to read"));
        }
        let most = there.min(self.left).min(buffer.len() as u64) as usize;
        let read = self.file.read_at(&mut buffer[..most], self.at)?;
        self.at += read as u64;
        self.left -= read as u64;
        Ok(read)
    }
}

impl Seek for Beginning<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
            SeekFrom::End(by) => self.length.checked_add_signed(by),
        };
        self.at = to.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn file(content: &[u8]) -> (File, u64) {
        let name = format!("dcd-archive-{:?}", std::thread::current().id());
        let path = std::env::temp_dir().join(name);
        let mut file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        std::fs::remove_file(path).unwrap();
        file.write_all(content).unwrap();
        (file, content.len() as u64)
    }

    fn zip(names: impl IntoIterator<Item = String>, data: &[u8]) -> Vec<u8> {
        let mut zip = Vec::new();
        for name in names {
            let mut header = vec![0; 30];
            header[..4].copy_from_slice(&0x0403_4b50_u32.to_le_bytes());
            header[18..22].copy_from_slice(&(data.len() as u32).to_le_bytes());
            header[22..26].copy_from_slice(&7_u32.to_le_bytes());
            header[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
            zip.extend(header);
            zip.extend(name.as_bytes());
            zip.extend(data);
        }
        zip
    }

    fn names(contents: &Contents) -> Vec<&str> {
        let entries = contents.entries.iter();
        entries.map(|entry| &*entry.name).collect()
    }

    #[test]
    fn a_zip_is_listed_as_far_as_it_is_there() {
        let names_of = ["one", "two/", "three"].map(str::to_owned);
        let (zip, all) = file(&zip(names_of, b"data"));
        let contents = of_zip(&zip, all);
        assert_eq!(names(&contents), ["one", "two/", "three"]);
        assert_eq!(contents.entries[1].size, 7);
        assert!(contents.entries[1].dir && !contents.entries[0].dir);
        // The header of the third one is not complete
        assert_eq!(names(&of_zip(&zip, all - 5)), ["one", "two/"]);
        assert_eq!(of_zip(&zip, 10), Contents::default());
    }

    #[test]
    fn long_names_end_a_list() {
        let long = |i: usize| format!("{i:05}{}", "x".repeat(65_000));
        let (zip, all) = file(&zip((0..200).map(long), b""));
        let contents = of_zip(&zip, all);
        assert!(contents.cut);
        assert_eq!(contents.entries.len(), NAMES / 65_005);
        // Each of these characters is six in the answer
        let long = |i: usize| format!("{i:05}{}", "\x01<".repeat(500));
        let (written, all) = file(&super::tests::zip((0..1000).map(long), b""));
        let contents = of_zip(&written, all);
        assert!(contents.cut);
        assert_eq!(contents.entries.len(), NAMES / 6_005);
    }

    #[test]
    fn a_tar_whose_name_has_no_end_is_not_read_to_its_end() {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::GNULongName);
        header.set_size(1 << 40);
        header.set_cksum();
        let (tar, _) = file(header.as_bytes());
        tar.set_len(1 << 32).unwrap();
        assert_eq!(of_tar(&tar, 1 << 32), Contents::default());
    }

    #[test]
    fn the_rest_of_a_tar_is_skipped() {
        let mut tar = tar::Builder::new(Vec::new());
        for (name, size) in [("first", 3), ("film", 40 << 20), ("last", 5)] {
            let mut header = tar::Header::new_gnu();
            header.set_size(size);
            let data = io::repeat(1).take(size);
            tar.append_data(&mut header, name, data).unwrap();
        }
        let (tar, all) = file(&tar.into_inner().unwrap());
        assert_eq!(names(&of_tar(&tar, all)), ["first", "film", "last"]);
        assert_eq!(names(&of_tar(&tar, 1 << 20)), ["first", "film"]);
    }
}
