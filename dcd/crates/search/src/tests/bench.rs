//! A search service of its own for each test, with the sites it asks.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use dcd_phpbox::{
    Account, Found, Plugin as Program, Query, Report, Run, RunError, RunFuture, Runner, Unavailable,
};
use serde_json::Value;
use tokio::time::sleep;

use super::vectors::cases;
use super::world::{Answer, Asked, World};
use crate::builtin;
use crate::plugin::{Plugin, Values};
use crate::service::{Search, Setup};
use crate::source::{Audience, Source};
use crate::store::{Edit, Store};

/// An info hash.
pub const HASH: &str = "6162636465666768696a6b6c6d6e6f7071727374";

/// A small file that is a torrent.
pub const TORRENT: &str =
    "d4:infod6:lengthi1e4:name5:a.iso12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee";

/// A folder of a test, gone when the test ends.
pub struct Folder(PathBuf);

impl Folder {
    pub fn new() -> Folder {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let name = format!("dcd-search-{}-{number}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        fs::create_dir(&folder).unwrap();
        Folder(folder)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// See the top of this file.
pub struct Bench {
    pub world: World,
    pub folder: Folder,
    pub runner: Arc<Fake>,
    pub search: Search,
}

impl Bench {
    /// Its built-in sources are off, so only what a test adds is asked.
    pub async fn new(site: impl Fn(&Asked) -> Answer + Send + Sync + 'static) -> Bench {
        Bench::with(false, site).await
    }

    pub async fn with(
        low_memory: bool,
        site: impl Fn(&Asked) -> Answer + Send + Sync + 'static,
    ) -> Bench {
        let (world, folder) = (World::new(site).await, Folder::new());
        let runner = Arc::new(Fake::default());
        let setup = Setup {
            folder: folder.path().to_owned(),
            version: "9.9.9".to_owned(),
            net: world.net.clone(),
            runner: Some(runner.clone()),
            low_memory,
        };
        let bench = Bench {
            search: Search::open(setup).unwrap(),
            runner,
            world,
            folder,
        };
        for plugin in builtin::all() {
            bench.switch(plugin.id(), false);
        }
        bench
    }

    pub fn store(&self) -> &Store {
        &self.search.0.asker.store
    }

    pub fn source(&self, id: &str) -> Arc<Source> {
        self.store().get(id).unwrap()
    }

    /// Installs a plugin file and switches it on.
    pub fn add(&self, file: &str, settings: &[(&str, &str)]) {
        let plugin = Plugin::read(file.as_bytes()).unwrap();
        self.store()
            .install(plugin, true, false, &values(settings))
            .unwrap();
    }

    pub fn add_server(&self, id: &str, url: &str, key: &str) {
        let plugin = Plugin::torznab(id, id).unwrap();
        let settings = values(&[("url", url), ("apikey", key)]);
        self.store()
            .install(plugin, true, false, &settings)
            .unwrap();
    }

    pub fn switch(&self, id: &str, on: bool) {
        self.edit(
            id,
            Edit {
                enabled: Some(on),
                ..Edit::default()
            },
        );
    }

    pub fn set(&self, id: &str, settings: &[(&str, &str)]) {
        self.edit(
            id,
            Edit {
                values: values(settings),
                ..Edit::default()
            },
        );
    }

    pub fn open_to(&self, id: &str, audience: Audience) {
        self.edit(
            id,
            Edit {
                audience: Some(audience),
                ..Edit::default()
            },
        );
    }

    fn edit(&self, id: &str, edit: Edit) {
        self.store().edit(id, edit).unwrap();
        self.search.0.asker.catalogues.forget(id);
    }

    /// Searches all sources as an administrator, and waits for the end.
    pub async fn find(&self, keyword: &str) -> Value {
        self.find_as("admin", true, keyword).await
    }

    pub async fn find_as(&self, owner: &str, admin: bool, keyword: &str) -> Value {
        let id = self.search.start(owner, admin, keyword, "", &[]).unwrap();
        self.end(owner, &id).await
    }

    /// The search as its owner sees it when it is over.
    pub async fn end(&self, owner: &str, id: &str) -> Value {
        self.until(owner, id, |view| view["done"] == true).await
    }

    pub async fn until(&self, owner: &str, id: &str, good: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..2000 {
            let view = self.search.view(owner, id).await.unwrap();
            let view = serde_json::from_slice(&view.to_json().unwrap()).unwrap();
            if good(&view) {
                return view;
            }
            sleep(Duration::from_millis(5)).await;
        }
        panic!("this never comes");
    }

    pub async fn torrent(
        &self,
        view: &Value,
        code: &str,
    ) -> Result<crate::TorrentFile, crate::Error> {
        let id = view["id"].as_str().unwrap();
        self.search.torrent("admin", true, id, code).await
    }
}

/// The clock of the runtime, `time` later.
pub async fn later(time: Duration) {
    tokio::time::pause();
    tokio::time::advance(time).await;
    tokio::time::resume();
}

pub fn values(values: &[(&str, &str)]) -> Values {
    let owned = |(id, value): &(&str, &str)| ((*id).to_owned(), (*value).to_owned());
    values.iter().map(owned).collect()
}

/// A plugin with a key, for the site at `host`. It reads what [`items`] writes.
pub fn source(id: &str, host: &str) -> String {
    let name = id.to_uppercase();
    format!(
        r#"{{"schema":1,"id":"{id}","name":"{name}","type":"json",
        "request":{{"url":"https://{host}/s?q={{query}}&key={{setting:key}}","headers":{{"X-Api-Key":"{{setting:key}}"}}}},
        "settings":[{{"id":"key","label":"Key","secret":true}}],
        "response":{{"items":"items","fields":{{"title":"t","infohash":"h","torrent":"u","page":"p"}}}}}}"#
    )
}

pub fn items(items: &[String]) -> String {
    format!(r#"{{"items":[{}]}}"#, items.join(","))
}

pub fn item(title: &str, hash: &str, torrent: &str) -> String {
    serde_json::json!({"t": title, "h": hash, "u": torrent}).to_string()
}

/// The result with this title.
pub fn hit<'a>(view: &'a Value, title: &str) -> Option<&'a Value> {
    let results = view["results"].as_array().unwrap();
    results.iter().find(|hit| hit["title"] == title)
}

/// The code of the file of a result.
pub fn code<'a>(view: &'a Value, title: &str) -> &'a str {
    hit(view, title).unwrap()["ref"].as_str().unwrap()
}

/// The state of a source in a search and what is said about it.
pub fn state<'a>(view: &'a Value, id: &str) -> (&'a str, &'a str) {
    let sources = view["sources"].as_array().unwrap();
    let source = sources.iter().find(|source| source["id"] == id).unwrap();
    (
        source["state"].as_str().unwrap(),
        source["error"].as_str().unwrap_or_default(),
    )
}

/// An answer that was recorded from a site, by the name it has in the vectors.
pub fn recorded(name: &str) -> String {
    let case = cases("search-answer")
        .into_iter()
        .find(|case| case.name.contains(name));
    case.unwrap().input["body"].as_str().unwrap().to_owned()
}

/// Stands for the sandbox: it runs nothing and answers what a test wants.
#[derive(Default)]
pub struct Fake(Mutex<Answers>);

pub struct Answers {
    pub available: Result<(), Unavailable>,
    pub found: Vec<Found>,
    pub verified: bool,
    pub error: Option<RunError>,
    /// What came.
    pub checks: usize,
    pub searches: Vec<(Program, Query)>,
    pub accounts: Vec<Account>,
}

impl Default for Answers {
    fn default() -> Answers {
        Answers {
            available: Ok(()),
            found: Vec::new(),
            verified: false,
            error: None,
            checks: 0,
            searches: Vec::new(),
            accounts: Vec::new(),
        }
    }
}

impl Fake {
    pub fn lock(&self) -> MutexGuard<'_, Answers> {
        self.0.lock().unwrap()
    }
}

impl Answers {
    fn run<T>(&self, answer: T) -> Run<T> {
        Run {
            outcome: self.error.map_or(Ok(answer), Err),
            report: Some(Report::default()),
        }
    }
}

impl Runner for Fake {
    fn available(&self) -> Result<(), Unavailable> {
        self.lock().available
    }

    fn check(&self) -> RunFuture<'_, Result<(), Unavailable>> {
        Box::pin(async {
            let mut answers = self.lock();
            answers.checks += 1;
            answers.available
        })
    }

    fn search(&self, plugin: Program, query: Query) -> RunFuture<'_, Run<Vec<Found>>> {
        Box::pin(async {
            let mut answers = self.lock();
            answers.searches.push((plugin, query));
            answers.run(answers.found.clone())
        })
    }

    fn verify(&self, _: Program, account: Account) -> RunFuture<'_, Run<bool>> {
        Box::pin(async {
            let mut answers = self.lock();
            answers.accounts.push(account);
            answers.run(answers.verified)
        })
    }
}
