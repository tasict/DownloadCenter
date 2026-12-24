use std::fs::{File, OpenOptions, TryLockError};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, Instant};
use std::{fmt, io, thread};

/// How long to wait between two attempts.
const PAUSE: Duration = Duration::from_millis(50);

/// A lock file that is held as long as this value lives, and that the kernel
/// releases when the process ends, however it ends.
#[derive(Debug)]
pub struct LockFile {
    _file: File,
}

/// Why a lock was not taken.
#[derive(Debug)]
pub enum LockError {
    /// Another process holds it, and still did after the wait.
    Held,
    Io(io::Error),
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LockError::Held => f.write_str("the lock is held by another process"),
            LockError::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for LockError {}

impl LockFile {
    /// Takes the lock at `path`, creating the file (0600) when it is missing.
    /// While someone else holds it, tries again until `patience` is over: a
    /// lock belongs to the open file, and a program the last holder was just
    /// starting has a copy of that until it runs, so the lock can outlive the
    /// process for a moment.
    pub fn acquire(path: &Path, patience: Duration) -> Result<LockFile, LockError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .map_err(LockError::Io)?;
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(LockFile { _file: file }),
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(e)) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(TryLockError::Error(e)) => return Err(LockError::Io(e)),
            }
            let left = patience.saturating_sub(start.elapsed());
            if left.is_zero() {
                return Err(LockError::Held);
            }
            thread::sleep(left.min(PAUSE));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;

    fn scratch(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("dcd-lock-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn one_holder() {
        let p = scratch("one");
        let first = LockFile::acquire(&p, Duration::ZERO).unwrap();
        let start = Instant::now();
        let second = LockFile::acquire(&p, Duration::from_millis(200));
        assert!(matches!(second, Err(LockError::Held)));
        assert!(start.elapsed() >= Duration::from_millis(200));
        assert!(start.elapsed() < Duration::from_secs(5));
        drop(first);
        LockFile::acquire(&p, Duration::ZERO).unwrap();
        std::fs::remove_file(&p).unwrap();
    }

    /// The holder is gone, but a copy of its descriptor is still open
    /// somewhere, as in a child between fork and exec.
    #[test]
    fn waits_for_a_leftover_copy() {
        let p = scratch("copy");
        let first = LockFile::acquire(&p, Duration::ZERO).unwrap();
        let copy = first._file.as_fd().try_clone_to_owned().unwrap();
        drop(first);
        assert!(matches!(
            LockFile::acquire(&p, Duration::ZERO),
            Err(LockError::Held)
        ));
        let end = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            drop(copy);
        });
        LockFile::acquire(&p, Duration::from_secs(5)).unwrap();
        end.join().unwrap();
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn a_link_is_not_followed() {
        let p = scratch("link");
        let target = scratch("target");
        std::os::unix::fs::symlink(&target, &p).unwrap();
        assert!(matches!(
            LockFile::acquire(&p, Duration::ZERO),
            Err(LockError::Io(_))
        ));
        assert!(!target.exists());
        std::fs::remove_file(&p).unwrap();
    }
}
