//! What the tests share: folders, sandboxes, a site to ask, and a look at what
//! is left of it all.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use dcd_net::{Net, Roots};
use dcd_phpbox::{Format, Found, Plugin, Query, Run, Runner, Sandbox, Settings};

pub use crate::site::{PUBLIC, Site, ok};

pub type Case = (&'static str, fn() -> Pin<Box<dyn Future<Output = ()>>>);

/// The tests of a file, by the names of their functions.
#[macro_export]
macro_rules! cases {
    ($($name:ident),* $(,)?) => {
        pub const CASES: &[$crate::world::Case] =
            &[$((stringify!($name), || Box::pin($name()))),*];
    };
}

pub const QTS: &str = "/usr/local/apache";

/// The users the tests run plugins as: never those of an installed Download
/// Center.
pub const USERS: [u32; 2] = [59995, 59994];

pub struct Folder(PathBuf);

impl Folder {
    pub fn new() -> Folder {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let folder = format!("sandbox-{}-{number}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        fs::create_dir(&folder).unwrap();
        Folder(folder)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn file(&self, name: &str, text: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn settings(folder: &Path) -> Settings {
    Settings {
        folder: folder.join("phpbox"),
        version: "test".to_owned(),
        net: Net::new(Roots::load(Path::new("/nonexistent"))),
        low_memory: false,
        development: true,
    }
}

impl Site {
    pub fn settings(&self, folder: &Path) -> Settings {
        Settings {
            net: self.net.clone(),
            ..settings(folder)
        }
    }
}

/// A search module that asks the site for its keyword. This is the body of its
/// `parse`, in which `$say` gives a result with a name and a value, and `$ask`
/// sends a request: with curl's own settings, for the text and the error.
pub fn module(folder: &Folder, body: &str) -> Plugin {
    module_of(folder, &MODULE.replace("BODY", body))
}

const MODULE: &str = r#"<?php
class Module {
    private $query;

    public function prepare($curl, $query) {
        $this->query = $query;
        curl_setopt($curl, CURLOPT_URL, 'http://site.example/' . rawurlencode($query));
    }

    public function parse($plugin, $response) {
        $say = function ($name, $value) use ($plugin) {
            $value = is_string($value) ? $value : json_encode($value);
            $plugin->addResult($name, $value, 0, '', '', '', 0, 0, '');
        };
        $ask = function ($url, $options = array()) {
            $curl = curl_init($url);
            curl_setopt_array($curl, $options + array(CURLOPT_RETURNTRANSFER => true));
            $text = curl_exec($curl);
            return array(curl_getinfo($curl, CURLINFO_HTTP_CODE), $text, curl_error($curl));
        };
        BODY
    }
}
"#;

/// A search module made of this program.
pub fn module_of(folder: &Folder, code: &str) -> Plugin {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    let file = folder.file(&format!("plugin-{number}/search.php"), code);
    Plugin {
        format: Format::Dlm,
        folder: file.parent().unwrap().to_owned(),
        entry: "search.php".to_owned(),
        class: "Module".to_owned(),
        account: false,
    }
}

pub fn query(keyword: &str) -> Query {
    Query {
        keyword: keyword.to_owned(),
        category: "all",
        limit: 100,
        account: None,
    }
}

/// What a plugin said, by the names it gave.
pub fn said(run: Run<Vec<Found>>) -> BTreeMap<String, String> {
    let found = run
        .outcome
        .unwrap_or_else(|why| panic!("{why:?} {:?}", run.report));
    found.into_iter().map(|f| (f.title, f.download)).collect()
}

/// Runs a module and returns what it said.
pub async fn run(sandbox: &Sandbox, plugin: &Plugin, keyword: &str) -> BTreeMap<String, String> {
    said(sandbox.search(plugin.clone(), query(keyword)).await)
}

/// The processes of the users of the tests.
pub fn processes() -> Vec<u32> {
    let numbers = fs::read_dir("/proc").unwrap().flatten();
    let numbers = numbers.filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok());
    numbers
        .filter(|pid| USERS.contains(&user_of(*pid)))
        .collect()
}

pub fn user_of(pid: u32) -> u32 {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    let line = status.lines().find_map(|line| line.strip_prefix("Uid:\t"));
    let user = line.and_then(|line| line.split('\t').next());
    user.and_then(|user| user.parse().ok()).unwrap_or(0)
}

/// Waits until there are that many processes in sandboxes.
pub async fn until_there_are(count: usize) {
    let end = Instant::now() + Duration::from_secs(10);
    while processes().len() != count {
        assert!(Instant::now() < end, "{:?} instead of {count}", processes());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// What should not be there any more after a test: processes, mounts, and
/// folders.
pub fn left_behind() -> Vec<String> {
    let end = Instant::now() + Duration::from_secs(3);
    while !processes().is_empty() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut left: Vec<String> = processes()
        .iter()
        .map(|pid| {
            let read = |name| fs::read_to_string(format!("/proc/{pid}/{name}")).unwrap_or_default();
            format!("process {pid} {:?}", read("cmdline"))
        })
        .collect();
    let ours = format!("sandbox-{}-", std::process::id());
    let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap();
    left.extend(
        mounts
            .lines()
            .filter(|line| line.contains(&ours))
            .map(|line| format!("mount {line}")),
    );
    let folders = fs::read_dir(std::env::temp_dir()).unwrap().flatten();
    let folders = folders.filter_map(|entry| entry.file_name().into_string().ok());
    left.extend(folders.filter(|name| name.starts_with(&ours)));
    left
}
