//! The files that tell the service script, the watchdog and the next dcd how
//! this one is doing.

use std::fs::{DirBuilder, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use dcd_logs::log;

/// The folder with everything the daemon keeps, and the names in it.
#[derive(Clone, Debug)]
pub struct Data(PathBuf);

/// Where the port is when nothing else was set.
const USUAL_PORT: u16 = 18780;

impl Data {
    /// Makes the folders there have to be. Nobody else can look into them.
    pub fn open(root: &Path) -> io::Result<Data> {
        let data = Data(root.join("data"));
        for folder in [data.0.clone(), data.run(""), data.logs()] {
            private_folder(&folder)?;
        }
        std::fs::set_permissions(&data.0, Permissions::from_mode(0o700))?;
        Ok(data)
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    pub fn folder(&self) -> &Path {
        &self.0
    }

    pub fn run(&self, name: &str) -> PathBuf {
        self.0.join("run").join(name)
    }

    pub fn logs(&self) -> PathBuf {
        self.0.join("logs")
    }

    /// The folder for temporary files, which starts empty: the NAS's own is
    /// small and shared by all.
    pub fn new_temporary(&self) -> io::Result<PathBuf> {
        let folder = self.path("tmp");
        match std::fs::remove_dir_all(&folder) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                log!("temporary files: {error}");
            }
            _ => {}
        }
        private_folder(&folder)?;
        Ok(folder)
    }

    /// The port in `http_port`, which the web server's configuration is made
    /// from. A file that names none is written anew.
    pub fn port(&self) -> u16 {
        let path = self.path("http_port");
        let set = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| text.trim().parse::<u16>().ok())
            .filter(|port| *port > 1024);
        set.unwrap_or_else(|| {
            if let Err(error) = write(&path, &format!("{USUAL_PORT}\n")) {
                log!("the port cannot be written down: {error}");
            }
            USUAL_PORT
        })
    }

    pub fn write_pid(&self) {
        let written = write(&self.run("dcd.pid"), &format!("{}\n", std::process::id()));
        if let Err(error) = written {
            log!("run/dcd.pid: {error}");
        }
    }

    /// What `run/dcd.pid` says, for a message.
    pub fn pid(&self) -> String {
        let text = std::fs::read_to_string(self.run("dcd.pid"));
        text.unwrap_or_default().trim().to_owned()
    }

    /// Says that requests are answered from now on.
    pub fn write_ready(&self) {
        let written = write(&self.run("ready"), &std::process::id().to_string());
        if let Err(error) = written {
            log!("run/ready: {error}");
        }
    }

    pub fn remove_ready(&self) {
        let _ = std::fs::remove_file(self.run("ready"));
    }

    /// The process that said it was ready and is gone without taking that
    /// back.
    pub fn crashed(&self) -> Option<u32> {
        let text = std::fs::read_to_string(self.run("ready")).ok()?;
        let pid = text.trim().parse().ok()?;
        (pid > 1 && pid != std::process::id() && !dcd_sys::alive(pid)).then_some(pid)
    }
}

fn private_folder(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// Writes a file only root can read. Whether a file by that name is there
/// makes no difference.
fn write(path: &Path, text: &str) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(text.as_bytes())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A folder that is gone with it.
    pub struct Scratch(PathBuf);

    impl Scratch {
        pub fn new(name: &str) -> Scratch {
            let name = format!("dcd-{name}-{}", std::process::id());
            let path = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Scratch(path.canonicalize().unwrap())
        }
    }

    impl std::ops::Deref for Scratch {
        type Target = Path;

        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn mode(path: &Path) -> u32 {
        path.symlink_metadata().unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn everything_is_private() {
        let root = Scratch::new("private");
        std::fs::create_dir(root.join("data")).unwrap();
        std::fs::set_permissions(root.join("data"), Permissions::from_mode(0o755)).unwrap();
        let data = Data::open(&root).unwrap();
        data.write_pid();
        data.write_ready();
        data.port();
        data.new_temporary().unwrap();
        for folder in ["", "run", "logs", "tmp"] {
            assert_eq!(mode(&data.path(folder)), 0o700, "{folder}");
        }
        for file in ["run/dcd.pid", "run/ready", "http_port"] {
            assert_eq!(mode(&data.path(file)), 0o600, "{file}");
        }
        assert_eq!(data.pid(), std::process::id().to_string());
        data.remove_ready();
        assert!(!data.run("ready").exists());
    }

    #[test]
    fn the_port_is_the_one_in_the_file() {
        let root = Scratch::new("port");
        let data = Data::open(&root).unwrap();
        for (text, port, after) in [
            ("18781\n", 18781, "18781\n"),
            (" 1025 ", 1025, " 1025 "),
            ("1024", USUAL_PORT, "18780\n"),
            ("70000", USUAL_PORT, "18780\n"),
            ("", USUAL_PORT, "18780\n"),
        ] {
            std::fs::write(data.path("http_port"), text).unwrap();
            assert_eq!(data.port(), port, "{text:?}");
            let now = std::fs::read_to_string(data.path("http_port")).unwrap();
            assert_eq!(now, after, "{text:?}");
        }
    }

    #[test]
    fn temporary_files_do_not_survive() {
        let root = Scratch::new("temporary");
        let data = Data::open(&root).unwrap();
        let folder = data.new_temporary().unwrap();
        std::fs::write(folder.join("upload"), "x").unwrap();
        data.new_temporary().unwrap();
        assert_eq!(folder.read_dir().unwrap().count(), 0);
    }

    #[test]
    fn a_dcd_that_ended_without_a_word() {
        let root = Scratch::new("crashed");
        let data = Data::open(&root).unwrap();
        assert_eq!(data.crashed(), None);
        for (text, crashed) in [
            ("2147483646", Some(2_147_483_646)),
            ("1", None),
            ("x", None),
        ] {
            std::fs::write(data.run("ready"), text).unwrap();
            assert_eq!(data.crashed(), crashed, "{text}");
        }
        data.write_ready();
        assert_eq!(data.crashed(), None);
    }
}
