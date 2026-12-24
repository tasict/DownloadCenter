//! The files that change hands: to dc-bt and back by their descriptors, and the
//! `.torrent` files of links, which dcd reads when it starts the next time.

use std::fs::{self, DirBuilder, File, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use dcd_safefs::{Access, Create, Dir};
use dcd_torrent::Magnet;

use crate::wire::LARGEST_INFO;

/// The folder for files on their way, which only root can enter.
#[derive(Clone, Debug)]
pub(crate) struct Passing(PathBuf);

impl Passing {
    pub fn new(folder: PathBuf) -> Passing {
        Passing(folder)
    }

    /// A new file without a name: only those know it who get a descriptor. The
    /// first one can write to it, the second one can read it.
    ///
    /// Whoever opens it once more by the number of the descriptor is asked for
    /// the right to, which `mode` gives.
    fn make(&self, mode: u32) -> io::Result<(File, File)> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = self.0.join(format!("dc-bt-{number}.tmp"));
        make_private(&self.0)?;
        // Left by a dcd that crashed
        remove(&path)?;
        let file = create(&path, mode)?;
        let opened = File::open(&path);
        remove(&path)?;
        Ok((file, opened?))
    }

    /// Gives a content to read.
    pub fn give(&self, content: &[u8], mode: u32) -> io::Result<OwnedFd> {
        let (mut file, opened) = self.make(mode)?;
        file.write_all(content)?;
        Ok(opened.into())
    }

    /// Gives something to write into. What comes of it is in the other one.
    pub fn ask(&self) -> io::Result<(OwnedFd, File)> {
        let (file, opened) = self.make(0o600)?;
        Ok((file.into(), opened))
    }
}

fn make_private(folder: &Path) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    fs::set_permissions(folder, Permissions::from_mode(0o700))
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn create(path: &Path, mode: u32) -> io::Result<File> {
    let mut options = File::options();
    let file = options.write(true).create_new(true).mode(mode).open(path)?;
    // Whatever the umask is
    file.set_permissions(Permissions::from_mode(mode))?;
    Ok(file)
}

/// The info dictionary that dc-bt has written, which has to have that length.
pub(crate) fn read_info(file: File, length: u64) -> io::Result<Vec<u8>> {
    let mut info = Vec::new();
    // dc-bt can still write to it, so it is read once, and only as far as that
    file.take(length.min(LARGEST_INFO) + 1)
        .read_to_end(&mut info)?;
    match info.len() as u64 == length {
        true => Ok(info),
        false => Err(io::ErrorKind::UnexpectedEof.into()),
    }
}

/// The `.torrent` file of an info dictionary. Each tracker is a tier of its own,
/// as in a link.
pub(crate) fn torrent_file(info: &[u8], trackers: &[String], link: &Magnet) -> Vec<u8> {
    let text = |text: &str| format!("{}:{text}", text.len());
    let mut all = b"d".to_vec();
    if let Some(first) = trackers.first() {
        let tiers = trackers.iter().map(|url| format!("l{}e", text(url)));
        let tiers = tiers.collect::<String>();
        all.extend(format!("8:announce{}13:announce-listl{tiers}e", text(first)).bytes());
    }
    all.extend(b"4:info");
    all.extend(info);
    if link.web_seeds().len() > 0 {
        let seeds: String = link.web_seeds().map(|url| text(&url)).collect();
        all.extend(format!("8:url-listl{seeds}e").bytes());
    }
    all.push(b'e');
    all
}

/// Writes `<folder>/<name>`, in place of one that may be there. It is there
/// whole or not at all.
pub(crate) fn write_down(folder: &Path, name: &str, content: &[u8]) -> io::Result<()> {
    make_private(folder)?;
    let (path, part) = (folder.join(name), folder.join(format!("{name}.tmp")));
    remove(&part)?;
    let written = create(&part, 0o600).and_then(|mut file| {
        file.write_all(content)?;
        file.sync_data()?;
        fs::rename(&part, &path)
    });
    if written.is_err() {
        let _ = remove(&part);
    }
    written
}

/// Opens a file of the official package.
pub(crate) fn open_official(path: &Path) -> Result<OwnedFd, dcd_safefs::Error> {
    let (folder, name) = (path.parent(), path.file_name());
    let (Some(folder), Some(name)) = (folder, name) else {
        return Err(dcd_safefs::Error::Name);
    };
    let file = Dir::open_real(folder)?.open_file(name, Access::Read, Create::Never)?;
    Ok(file.into())
}
