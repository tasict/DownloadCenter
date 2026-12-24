//! The files of `/etc` for a program that sees nothing else of the NAS.

use std::fs::{self, File, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Where the C library looks for names, and for the local time.
const FILES: [&str; 3] = ["hosts", "localtime", "resolv.conf"];
/// More than this is no list of names.
const LARGEST: u64 = 16 << 20;

/// Copies, since QTS puts new files in the place of old ones: a program that was
/// shown the file itself would go on with the old one.
#[derive(Debug)]
pub(crate) struct Etc {
    from: PathBuf,
    to: PathBuf,
    /// What was copied last, or could not be.
    seen: [Option<Stamp>; FILES.len()],
}

type Stamp = (u64, u64, u64, (i64, i64), (i64, i64));

impl Etc {
    /// In a folder that has nothing else in it.
    pub fn new(from: &Path, to: &Path) -> io::Result<Etc> {
        match fs::remove_dir_all(to) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        fs::create_dir_all(to)?;
        // Whatever the umask is
        fs::set_permissions(to, Permissions::from_mode(0o755))?;
        let mut etc = Etc {
            from: from.to_owned(),
            to: to.to_owned(),
            seen: Default::default(),
        };
        etc.refresh();
        Ok(etc)
    }

    /// Copies what has changed. What cannot be read is as if it were not there.
    pub fn refresh(&mut self) {
        for (name, seen) in FILES.iter().zip(&mut self.seen) {
            let from = self.from.join(name);
            let now = fs::metadata(&from).ok().filter(fs::Metadata::is_file);
            let now = now.map(|st| {
                let (modified, changed) =
                    ((st.mtime(), st.mtime_nsec()), (st.ctime(), st.ctime_nsec()));
                (st.dev(), st.ino(), st.size(), modified, changed)
            });
            if now == *seen {
                continue;
            }
            *seen = now;
            let to = self.to.join(name);
            if now.is_none() || copy(&from, &to).is_err() {
                let _ = fs::remove_file(&to);
            }
        }
    }
}

/// It is there whole or not at all.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let mut content = Vec::new();
    File::open(from)?.take(LARGEST).read_to_end(&mut content)?;
    let part = to.with_added_extension("part");
    let mut options = File::options();
    let options = options.write(true).create(true).truncate(true).mode(0o644);
    let mut file = options.open(&part)?;
    file.set_permissions(Permissions::from_mode(0o644))?;
    file.write_all(&content)?;
    fs::rename(&part, to)
}
