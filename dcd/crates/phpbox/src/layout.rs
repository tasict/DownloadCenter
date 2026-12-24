//! What of the NAS the sandbox shows: PHP, the libraries it needs, and nothing
//! else that could be run.

use std::collections::BTreeMap;
use std::fs::{self, File, Metadata};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::elf::{Elf, Machine};
use crate::run::Unavailable;

/// Where things are in the sandbox.
pub(crate) const PHP: &str = "/php/php";
pub(crate) const EXTENSIONS: &str = "/php";
pub(crate) const LIBRARIES: &str = "/lib";
pub(crate) const AUTHORITIES: &str = "/etc/ssl/certs";

/// Loaded when PHP has them; it always needs `curl`.
const OPTIONAL: [&str; 4] = ["mbstring", "iconv", "openssl", "zlib"];

/// Where QTS has its libraries, in the order its loader looks.
const SYSTEM: [&str; 4] = ["/lib", "/usr/lib", "/lib64", "/usr/lib64"];

/// Files that are read and not run: the authorities of the system, and the
/// languages of the C library.
const DATA: [&str; 2] = [AUTHORITIES, "/usr/lib/locale"];

/// More than PHP needs; what a file says about itself does not decide it.
const MAX_LIBRARIES: usize = 256;

/// A file or folder of the NAS, and where the sandbox has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Shown {
    pub from: PathBuf,
    pub at: PathBuf,
    /// Part of PHP: everything else cannot be run or loaded.
    pub program: bool,
}

/// Two are equal as long as nothing of it was moved or replaced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    pub shown: Vec<Shown>,
    pub extensions: Vec<&'static str>,
    stamps: Vec<(u64, u64, i64)>,
}

impl Layout {
    /// Looks at the PHP in `tree`, which has `bin`, `modules` and `lib`.
    /// Nothing is run.
    pub fn find(tree: &Path) -> Result<Layout, Unavailable> {
        let link = tree.join("bin/php");
        let about = fs::metadata(&link).map_err(|_| Unavailable::PhpMissing)?;
        let broken = Unavailable::PhpDoesNotStart;
        if !about.is_file() || about.mode() & 0o111 == 0 {
            return Err(broken);
        }
        let php = fs::canonicalize(&link).map_err(|_| broken)?;
        let elf = read(&php).ok_or(broken)?;

        let mut layout = Layout {
            shown: Vec::new(),
            extensions: Vec::new(),
            stamps: Vec::new(),
        };
        layout.show(php, PHP.into(), true);
        if let Some(loader) = &elf.loader {
            let at = PathBuf::from(loader);
            let mut parts = at.components();
            let plain = parts.next() == Some(Component::RootDir)
                && parts.all(|part| matches!(part, Component::Normal(_)));
            let from = fs::canonicalize(&at).ok().filter(|_| plain);
            layout.show(from.ok_or(broken)?, at, true);
        }

        let mut libraries = Libraries::new(tree, &elf);
        libraries.add(&elf);
        for name in ["curl"].into_iter().chain(OPTIONAL) {
            let file = tree.join("modules").join(format!("{name}.so"));
            if let Ok(file) = fs::canonicalize(file) {
                libraries.add(&read(&file).ok_or(broken)?);
                let at = Path::new(EXTENSIONS).join(format!("{name}.so"));
                layout.show(file, at, true);
                layout.extensions.push(name);
            } else if name == "curl" {
                return Err(Unavailable::PhpLacksCurl);
            }
        }
        for (name, file) in libraries.found {
            layout.show(file, Path::new(LIBRARIES).join(name), true);
        }
        for folder in DATA {
            if let Ok(from) = fs::canonicalize(folder) {
                layout.show(from, folder.into(), false);
            }
        }
        Ok(layout)
    }

    fn show(&mut self, from: PathBuf, at: PathBuf, program: bool) {
        let stamp = |about: Metadata| (about.dev(), about.ino(), about.mtime());
        self.stamps.extend(fs::metadata(&from).map(stamp));
        self.shown.push(Shown { from, at, program });
    }
}

/// The libraries of PHP and of its extensions, with those they need themselves.
/// One that is missing is left out: then PHP does not start, and says so.
struct Libraries {
    machine: Machine,
    loader: Option<String>,
    folders: Vec<PathBuf>,
    found: BTreeMap<String, PathBuf>,
}

impl Libraries {
    fn new(tree: &Path, php: &Elf) -> Libraries {
        let own = tree.join("lib");
        let folders = SYSTEM.iter().map(PathBuf::from).chain([own]);
        let loader = php.loader.as_deref().and_then(|l| l.rsplit('/').next());
        Libraries {
            machine: php.machine,
            loader: loader.map(str::to_owned),
            folders: folders.filter_map(|f| fs::canonicalize(f).ok()).collect(),
            found: BTreeMap::new(),
        }
    }

    fn add(&mut self, program: &Elf) {
        let mut wanted = vec![self.wants(program)];
        while let Some((names, first)) = wanted.pop() {
            for name in names {
                let known = self.found.contains_key(&name) || self.loader.as_ref() == Some(&name);
                if known || name.contains('/') || self.found.len() == MAX_LIBRARIES {
                    continue;
                }
                if let Some((file, elf)) = self.find(&name, &first) {
                    self.found.insert(name, file);
                    wanted.push(self.wants(&elf));
                }
            }
        }
    }

    /// The names it needs, and which folders of ours it prefers.
    fn wants(&self, elf: &Elf) -> (Vec<String>, Vec<PathBuf>) {
        let named = elf.folders.iter().filter(|folder| folder.starts_with('/'));
        let named = named.filter_map(|folder| fs::canonicalize(folder).ok());
        let ours = named.filter(|folder| self.folders.contains(folder));
        (elf.libraries.clone(), ours.collect())
    }

    fn find(&self, name: &str, first: &[PathBuf]) -> Option<(PathBuf, Elf)> {
        first.iter().chain(&self.folders).find_map(|folder| {
            let file = fs::canonicalize(folder.join(name)).ok()?;
            let elf = read(&file).filter(|elf| elf.machine == self.machine)?;
            Some((file, elf))
        })
    }
}

fn read(path: &Path) -> Option<Elf> {
    let file = File::open(path).ok()?;
    file.metadata().ok()?.is_file().then(|| Elf::read(&file))?
}
