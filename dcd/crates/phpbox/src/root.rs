//! The root of the sandbox. It is made in memory, in the sandbox's own list of
//! mounts, so the NAS never sees any of it and nothing has to be cleared.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use dcd_sys::Allow;

use crate::config::Config;
use crate::php::{CACERT, FILES};

const DEVICES: [&str; 3] = ["/dev/null", "/dev/zero", "/dev/urandom"];

/// Mounts everything but the plugin. Only for a process that has mounts of its
/// own.
pub(crate) fn build(config: &Config) -> io::Result<()> {
    dcd_sys::set_host_name("sandbox")?;
    dcd_sys::keep_mounts_here()?;
    let writable = Allow {
        write: true,
        ..Allow::default()
    };
    let root = Root(&config.root);
    dcd_sys::mount_memory(root.0, "size=32m,nr_inodes=4096,mode=0755", writable)?;
    for folder in ["/tmp", "/plugin", "/host"] {
        root.folder(Path::new(folder))?;
    }

    for shown in &config.shown {
        let allow = Allow {
            execute: shown.program,
            ..Allow::default()
        };
        root.show(&shown.from, &shown.at, allow)?;
    }
    let device = Allow {
        devices: true,
        ..Allow::default()
    };
    for name in DEVICES {
        root.show(Path::new(name), Path::new(name), device)?;
    }
    for (name, text) in FILES {
        root.file(&Path::new("/host").join(name), text.as_bytes())?;
    }
    if let Some(file) = &config.authorities {
        root.show(file, Path::new(CACERT), Allow::default())?;
    }
    let tmp = root.place(Path::new("/tmp"));
    dcd_sys::mount_memory(&tmp, "size=16m,nr_inodes=1024,mode=1777", writable)
}

/// Copies the files of the plugin, which nobody but dcd can read where they
/// are. Anything but files and folders is left out.
pub(crate) fn add_plugin(config: &Config) -> io::Result<()> {
    let to = Root(&config.root).place(Path::new("/plugin"));
    config
        .plugin
        .as_ref()
        .map_or(Ok(()), |from| copy(from, &to))
}

/// Nothing of the NAS can be reached from here on, and nothing of this root be
/// changed but `/tmp`.
pub(crate) fn enter(config: &Config) -> io::Result<()> {
    dcd_sys::change_memory(&config.root, Allow::default())?;
    dcd_sys::enter_root(&config.root)?;
    std::env::set_current_dir("/plugin")
}

/// Paths here are those in the sandbox.
struct Root<'a>(&'a Path);

impl Root<'_> {
    fn place(&self, path: &Path) -> PathBuf {
        self.0.join(path.strip_prefix("/").unwrap_or(path))
    }

    fn folder(&self, path: &Path) -> io::Result<()> {
        fs::create_dir_all(self.place(path))
    }

    fn file(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        write(&self.place(path), bytes)
    }

    fn show(&self, from: &Path, at: &Path, allow: Allow) -> io::Result<()> {
        if fs::metadata(from)?.is_dir() {
            self.folder(at)?;
        } else {
            if let Some(folder) = at.parent() {
                self.folder(folder)?;
            }
            self.file(at, b"")?;
        }
        dcd_sys::show(from, &self.place(at), allow)
    }
}

/// How much there can be was decided when the package was read; the memory the
/// root is in has its own limit.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            fs::create_dir(&to)?;
            copy(&from, &to)?;
        } else if kind.is_file() {
            write(&to, &fs::read(&from)?)?;
        }
    }
    Ok(())
}

fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    let mut file = options
        .write(true)
        .create_new(true)
        .mode(0o444)
        .open(path)?;
    file.write_all(bytes)
}
