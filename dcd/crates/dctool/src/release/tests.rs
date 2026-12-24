#[path = "../../../trackers/src/tests/server.rs"]
mod server;

mod fake;
mod local;
mod network;
mod published;

use std::fs;
use std::path::{Path, PathBuf};

use super::{Account, run};
use crate::console::Console;

/// What a command printed and how it ended.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    code: u8,
    out: String,
    errors: String,
}

impl Outcome {
    fn new(code: u8, out: &str, errors: &str) -> Outcome {
        Outcome {
            code,
            out: out.to_owned(),
            errors: errors.to_owned(),
        }
    }
}

fn run_at(api: &str, command: &str, args: &[&str]) -> Outcome {
    let (mut out, mut errors) = (Vec::new(), Vec::new());
    let mut console = Console {
        out: &mut out,
        errors: &mut errors,
    };
    let account = Account {
        api: api.to_owned(),
        token: "secret-token".to_owned(),
    };
    let code = run(command, args, account, &mut console);
    let text = |bytes| String::from_utf8(bytes).unwrap();
    Outcome {
        code,
        out: text(out),
        errors: text(errors),
    }
}

/// Runs a command that has nothing to ask GitHub. Port 1 answers nobody.
fn run_local(command: &str, args: &[&str]) -> Outcome {
    run_at("http://127.0.0.1:1", command, args)
}

/// A folder that is gone after the test.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let name = format!("dctool-{name}-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }

    fn write(&self, name: &str, content: impl AsRef<[u8]>) -> String {
        fs::write(self.0.join(name), content).unwrap();
        self.path(name)
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap()
    }

    /// Makes a key and a signed release with small packages.
    fn release(&self, version: &str) {
        if !Path::new(&self.path("key")).exists() {
            let made = run_local(
                "keygen",
                &["-key", &self.path("key"), "-pub", &self.path("pub")],
            );
            assert_eq!(made.code, 0, "{made:?}");
        }
        for name in super::packages(version) {
            self.write(&name, format!("package {name}"));
        }
        let folder = self.path("");
        for (command, args) in [
            ("sums", ["-version", version, "-dir", &folder]),
            ("sign", ["-key", &self.path("key"), "-dir", &folder]),
        ] {
            assert_eq!(run_local(command, &args), Outcome::new(0, "", ""));
        }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const CHANGELOG: &str = "\
# Changes

## 2.0.0

- A new daemon

## 2.0.0-beta.1

- Something to try

## 1.5.1

- Fixes
";
