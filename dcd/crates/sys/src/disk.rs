use std::io;
use std::os::fd::AsFd;
use std::path::Path;

/// Bytes an ordinary account can still write on the file system `path` is on.
/// A path that does not exist yet stands for the nearest folder above it that
/// does. `None` when nothing on the way answers.
///
/// For showing and comparing numbers only: the path is looked up by name, so
/// in a folder of somebody else it can lead to another volume.
pub fn free_space(path: &Path) -> Option<u64> {
    path.ancestors()
        .filter(|p| !p.as_os_str().is_empty())
        .find_map(|p| rustix::fs::statvfs(p).ok())
        .map(|s| available(&s))
}

/// Free space of the file system an open file or folder is on.
pub fn free_space_at(fd: impl AsFd) -> io::Result<u64> {
    Ok(available(&rustix::fs::fstatvfs(fd)?))
}

fn available(s: &rustix::fs::StatVfs) -> u64 {
    // f_bavail counts fragments, which are blocks on every Linux file system
    s.f_bavail.saturating_mul(s.f_frsize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_folders_stand_for_their_parent() {
        let dir = std::env::temp_dir();
        let there = free_space(&dir).unwrap();
        assert!(there > 0);
        assert!(free_space(&dir.join("not/there/at all")).is_some());
        assert_eq!(free_space(Path::new("")), None);
        assert_eq!(free_space(Path::new("relative-and-missing")), None);
        let open = std::fs::File::open(&dir).unwrap();
        assert!(free_space_at(&open).unwrap() > 0);
    }
}
