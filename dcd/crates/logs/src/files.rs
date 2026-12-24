use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rustix::fs::OFlags;

/// `dcd.log`, `dc-dl.log` and `dc-bt.log`, each with an older copy of the same
/// size: the folder holds about 15 MiB at most.
pub const MAX: u64 = 2 << 20;
/// `update.log`.
pub const UPDATE_MAX: u64 = 1 << 20;
/// `watchdog.log`, which the service script cuts too.
pub const WATCHDOG_MAX: u64 = 256 << 10;

/// The path with something behind it: `dcd.log.1`.
pub(crate) fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut p = OsString::from(path);
    p.push(suffix);
    p.into()
}

/// Options for a file of this folder: never through a link, and never waiting
/// for the other end of a pipe.
pub(crate) fn options() -> OpenOptions {
    let mut o = OpenOptions::new();
    o.mode(0o600)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    o
}

/// The size of a regular file, `None` for anything else.
fn size(path: &Path) -> Option<u64> {
    fs::symlink_metadata(path)
        .ok()
        .filter(fs::Metadata::is_file)
        .map(|m| m.len())
}

/// Moves a file that is larger than `max` to `.1`. For a file nobody has open:
/// an engine's log before the engine starts.
pub fn rotate(path: &Path, max: u64) {
    if size(path).is_some_and(|n| n > max) {
        let _ = fs::rename(path, beside(path, ".1"));
    }
}

/// Keeps a file that a running program appends to under `max`: it is copied to
/// `.1`, then cut to nothing, and the program goes on at the new end. Lines
/// that are written between the copy and the cut are lost.
pub fn copy_truncate(path: &Path, max: u64) {
    if size(path).is_none_or(|n| n <= max) {
        return;
    }
    let tmp = beside(path, ".1.tmp");
    let copy = || -> io::Result<()> {
        let mut from = options().read(true).write(true).open(path)?;
        // What an interrupted copy left, or a link somebody put there
        let _ = fs::remove_file(&tmp);
        let mut to = options().write(true).create_new(true).open(&tmp)?;
        io::copy(&mut from, &mut to)?;
        fs::rename(&tmp, beside(path, ".1"))?;
        from.set_len(0)
    };
    if copy().is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

/// Cuts a file nobody keeps open to its last half, starting at a line, when it
/// is larger than `max`, and makes it private.
pub fn keep_tail(path: &Path, max: u64) {
    let Ok(st) = fs::symlink_metadata(path) else {
        return;
    };
    if !st.is_file() {
        return;
    }
    if st.mode() & 0o777 != 0o600 {
        let _ = fs::set_permissions(path, Permissions::from_mode(0o600));
    }
    if st.len() <= max {
        return;
    }
    let tmp = beside(path, ".tmp");
    let cut = || -> io::Result<()> {
        let end = tail(path, max / 2)?;
        let _ = fs::remove_file(&tmp);
        io::Write::write_all(
            &mut options().write(true).create_new(true).open(&tmp)?,
            &end,
        )?;
        fs::rename(&tmp, path)
    };
    if cut().is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

/// At most the last `n` bytes of a regular file, starting at a line: what is
/// left of a line in front of that is dropped.
pub fn tail(path: &Path, n: u64) -> io::Result<Vec<u8>> {
    let mut file: File = options().read(true).open(path)?;
    let st = file.metadata()?;
    if !st.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let from = st.len().saturating_sub(n);
    file.seek(SeekFrom::Start(from))?;
    let mut end = Vec::new();
    // Not what is written meanwhile
    file.take(st.len() - from).read_to_end(&mut end)?;
    if from > 0 {
        let line = end
            .iter()
            .position(|b| *b == b'\n')
            .map_or(end.len(), |i| i + 1);
        end.drain(..line);
    }
    Ok(end)
}

/// The pass over the folder of the logs, once a minute: the logs of the engines
/// are copied and cut, those of the installer and the watchdog keep their last
/// half. `dcd.log` is looked after by [`crate::Log`] itself.
pub fn maintain(logs: &Path) {
    copy_truncate(&logs.join("dc-dl.log"), MAX);
    copy_truncate(&logs.join("dc-bt.log"), MAX);
    keep_tail(&logs.join("update.log"), UPDATE_MAX);
    keep_tail(&logs.join("watchdog.log"), WATCHDOG_MAX);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::tests::scratch;
    use std::io::Write;

    fn fill(path: &Path, n: usize) {
        let line = "2026/11/27 10:00:00 line\n";
        fs::write(path, line.repeat(n.div_ceil(line.len()))).unwrap();
    }

    #[test]
    fn rotate_only_large_files() {
        let d = scratch();
        let p = d.join("dc-bt.log");
        fill(&p, 100);
        rotate(&p, 1000);
        assert!(size(&p).is_some() && size(&beside(&p, ".1")).is_none());
        fill(&p, 2000);
        rotate(&p, 1000);
        assert!(size(&p).is_none() && size(&beside(&p, ".1")).unwrap() >= 2000);
        rotate(&d.join("missing"), 0);
    }

    #[test]
    fn copy_truncate_under_a_writer() {
        let d = scratch();
        let p = d.join("dc-dl.log");
        fill(&p, 3000);
        let mut writer = OpenOptions::new().append(true).open(&p).unwrap();
        copy_truncate(&p, 5000);
        assert!(size(&p).unwrap() >= 3000);
        // A leftover, and a link where the copy goes, do not stop or divert it
        let elsewhere = d.join("elsewhere");
        fs::write(&elsewhere, "ORIGINAL").unwrap();
        std::os::unix::fs::symlink(&elsewhere, beside(&p, ".1.tmp")).unwrap();
        copy_truncate(&p, 1000);
        assert_eq!(size(&p), Some(0));
        assert!(size(&beside(&p, ".1")).unwrap() >= 3000);
        assert_eq!(
            fs::metadata(beside(&p, ".1")).unwrap().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read(&elsewhere).unwrap(), b"ORIGINAL");
        writer.write_all(b"after\n").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"after\n");
        assert_eq!(fs::read_dir(&*d).unwrap().count(), 3);
    }

    #[test]
    fn keep_tail_at_a_line() {
        let d = scratch();
        let p = d.join("update.log");
        fill(&p, 5000);
        fs::set_permissions(&p, Permissions::from_mode(0o644)).unwrap();
        keep_tail(&p, 2000);
        let st = fs::metadata(&p).unwrap();
        assert!(st.len() > 900 && st.len() <= 1000);
        assert_eq!(st.mode() & 0o777, 0o600);
        assert!(fs::read(&p).unwrap().starts_with(b"2026/"));
        // Below its limit: only made private
        fs::set_permissions(&p, Permissions::from_mode(0o666)).unwrap();
        keep_tail(&p, 2000);
        assert_eq!(
            (
                fs::metadata(&p).unwrap().len(),
                fs::metadata(&p).unwrap().mode() & 0o777
            ),
            (st.len(), 0o600)
        );
    }

    #[test]
    fn tail_of_regular_files() {
        let d = scratch();
        let p = d.join("a.log");
        fs::write(&p, "one\ntwo\nthree").unwrap();
        for (n, want) in [
            (100, "one\ntwo\nthree"),
            (13, "one\ntwo\nthree"),
            (12, "two\nthree"),
            (9, "three"),
            (5, ""),
            (0, ""),
        ] {
            assert_eq!(tail(&p, n).unwrap(), want.as_bytes(), "{n}");
        }
        std::os::unix::fs::symlink(&p, d.join("b.log")).unwrap();
        assert!(tail(&d.join("b.log"), 100).is_err());
        assert!(tail(&d, 100).is_err());
        rustix::fs::mkfifoat(rustix::fs::CWD, d.join("pipe"), 0o600.into()).unwrap();
        assert!(tail(&d.join("pipe"), 100).is_err());
        keep_tail(&d.join("pipe"), 0);
        copy_truncate(&d.join("b.log"), 0);
        assert!(size(&p).unwrap() > 0);
    }

    #[test]
    fn maintain_each_file_its_way() {
        let d = scratch();
        for n in [
            "dc-dl.log",
            "dc-bt.log",
            "update.log",
            "watchdog.log",
            "dcd.log",
        ] {
            fill(&d.join(n), 3 << 20);
        }
        maintain(&d);
        for n in ["dc-dl.log", "dc-bt.log"] {
            assert_eq!(size(&d.join(n)), Some(0));
            assert!(size(&d.join(format!("{n}.1"))).unwrap() >= 3 << 20);
        }
        assert!(size(&d.join("update.log")).unwrap() <= UPDATE_MAX / 2);
        assert!(size(&d.join("watchdog.log")).unwrap() <= WATCHDOG_MAX / 2);
        assert!(size(&d.join("dcd.log")).unwrap() >= 3 << 20);
    }
}
