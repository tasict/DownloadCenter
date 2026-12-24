#![allow(clippy::unwrap_used)]

mod backups;
mod parts;
mod script;
#[path = "../../../trackers/src/tests/server.rs"]
mod server;
#[path = "../../../compat/tests/vectors/mod.rs"]
mod vectors;

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use dcd_net::{Net, Profile, Proxies, ProxyKind};
use dcd_release::{
    Feed, FeedAsset, FeedRelease, INFO_NAME, PublicKey, SIGNATURE_NAME, SUMS_NAME, SigningKey,
    Sums, format_sums, hash, package_name,
};
use dcd_store::{Batch, Faults, Store};
use ring::digest::{SHA256, digest};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::json;

use crate::fetch::Parts;
use crate::service::Inside;
use crate::*;
use server::{Answer, Server, net};

const ARCH: &str = "x86_64";
const NOW: i64 = 1_800_000_000;

/// A folder of this test only, whose name the shell has to be protected from.
pub(crate) struct Folder(pub(crate) PathBuf);

impl Folder {
    pub(crate) fn new() -> Folder {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "dcd-update it's $(id) {}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Folder(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A key made for the tests from a word, and the file of its public half.
fn test_key(word: &str) -> (SigningKey, &'static str) {
    let seed = digest(&SHA256, word.as_bytes());
    let pair = Ed25519KeyPair::from_seed_unchecked(seed.as_ref()).unwrap();
    let public = pair.public_key().as_ref();
    let private = BASE64_STANDARD.encode([seed.as_ref(), public].concat());
    let private = format!("dcrelease-ed25519-private {private}");
    let public = format!("dcrelease-ed25519 {}", BASE64_STANDARD.encode(public));
    let key = SigningKey::parse(private.as_bytes()).unwrap();
    (key, Box::leak(public.into_boxed_str()))
}

/// Releases in a folder, and the feed that lists them.
struct Site {
    folder: Folder,
    feed: Vec<FeedRelease>,
}

impl Site {
    fn new() -> Site {
        Site {
            folder: Folder::new(),
            feed: Vec::new(),
        }
    }

    fn of(releases: &[(&str, i64)]) -> Site {
        let mut site = Site::new();
        for (version, schema) in releases {
            site.add(version, *schema);
        }
        site
    }

    fn file(&self, version: &str, name: &str) -> PathBuf {
        self.folder.0.join(version).join(name)
    }

    /// Publishes a version with a package for one architecture.
    fn add(&mut self, version: &str, schema: i64) {
        let info = json!({ "version": version, "schema": schema, "channel": "release" });
        self.publish(version, Some(&info.to_string()), b"");
        self.feed[0].schema = schema;
    }

    fn publish(&mut self, version: &str, info: Option<&str>, package: &[u8]) {
        let name = package_name(version, ARCH);
        let package = match package {
            b"" => format!("package {version}").into_bytes(),
            package => package.to_vec(),
        };
        let mut files = vec![(name.clone(), package)];
        files.extend(info.map(|info| (INFO_NAME.to_owned(), info.as_bytes().to_vec())));
        fs::create_dir_all(self.file(version, "")).unwrap();
        let mut sums = Sums::new();
        for (name, content) in &files {
            fs::write(self.file(version, name), content).unwrap();
            sums.insert(name.clone(), hash(&**content).unwrap().0);
        }
        self.sign(version, &sums);
        let url = |name: &str| format!("file://{}", self.file(version, name).display());
        let asset = FeedAsset {
            name: name.clone(),
            url: url(&name),
            size: files[0].1.len() as i64,
            sha256: sums[&name].clone(),
        };
        let release = FeedRelease {
            version: version.to_owned(),
            tag: format!("v{version}"),
            date: "2026-10-03".to_owned(),
            schema: 1,
            notes: format!("notes {version}"),
            sums_url: url(SUMS_NAME),
            sig_url: url(SIGNATURE_NAME),
            assets: BTreeMap::from([(ARCH.to_owned(), asset)]),
            ..FeedRelease::default()
        };
        self.feed.insert(0, release);
    }

    fn sign(&self, version: &str, sums: &Sums) {
        let sums = format_sums(sums);
        let signature = test_key("release").0.sign(sums.as_bytes());
        fs::write(self.file(version, SUMS_NAME), sums).unwrap();
        fs::write(self.file(version, SIGNATURE_NAME), signature).unwrap();
    }

    /// The feed as text, and as the file an installation reads.
    fn write(&self) -> String {
        let feed = Feed {
            schema: 1,
            generated: String::new(),
            repo: String::new(),
            latest: None,
            latest_prerelease: None,
            releases: self.feed.clone(),
        };
        let text = serde_json::to_string(&feed).unwrap();
        fs::write(self.folder.0.join("updates.json"), &text).unwrap();
        text
    }

    /// An installation of that version, which has read the feed.
    async fn installed(&self, version: &'static str, schema: i64) -> Installed {
        let installed = Installed::new(version, schema);
        self.write();
        let feed = self.folder.0.join("updates.json");
        installed.feed(&format!("file://{}", feed.display()));
        let installed = installed.open().await;
        installed.updater().check().await.unwrap();
        installed
    }
}

struct Installed {
    _folder: Folder,
    root: PathBuf,
    data: PathBuf,
    version: &'static str,
    schema: i64,
    key: &'static str,
    parts: Parts,
    net: Net,
    store: Store,
    faults: Faults,
    now: Arc<AtomicI64>,
    launched: Arc<Mutex<Vec<PathBuf>>>,
    updater: Option<Updater>,
}

impl Installed {
    fn new(version: &'static str, schema: i64) -> Installed {
        let folder = Folder::new();
        let root = folder.0.join("DownloadCenter");
        let data = root.join("data");
        for folder in [root.join("bin"), data.join("logs")] {
            fs::create_dir_all(folder).unwrap();
        }
        fs::write(root.join("bin/arch"), format!("{ARCH}\n")).unwrap();
        let faults = Faults::default();
        Installed {
            _folder: folder,
            store: Store::open_with(&data.join("dc.db"), faults.clone()).unwrap(),
            root,
            data,
            version,
            schema,
            key: test_key("release").1,
            parts: Parts {
                size: 64 << 10,
                workers: 4,
                tries: 3,
                pause: Duration::from_millis(10),
            },
            net: net(&[]),
            faults,
            now: Arc::new(AtomicI64::new(NOW)),
            launched: Arc::default(),
            updater: None,
        }
    }

    fn feed(&self, url: &str) {
        fs::write(self.data.join("update_feed"), format!("{url}\n")).unwrap();
    }

    /// Starts the updater, for the first time or again.
    async fn open(mut self) -> Installed {
        let (launched, now) = (self.launched.clone(), self.now.clone());
        let setup = Setup {
            net: self.net.clone(),
            store: self.store.clone(),
            root: &self.root,
            data: &self.data,
            version: self.version,
        };
        let inside = Inside {
            key: self.key,
            schema: self.schema,
            parts: self.parts,
            launch: Arc::new(move |script| {
                launched.lock().unwrap().push(script.to_owned());
                Ok(())
            }),
            now: Arc::new(move || now.load(Ordering::SeqCst)),
        };
        self.updater = Some(Updater::with(setup, inside).await.unwrap());
        self
    }

    fn updater(&self) -> &Updater {
        self.updater.as_ref().unwrap()
    }

    fn launched(&self) -> Vec<PathBuf> {
        self.launched.lock().unwrap().clone()
    }

    /// Installs a version, as far as the installer or a failure.
    async fn install(&self, version: &str, restore: bool) -> Job {
        self.updater().install(version, restore).unwrap();
        self.done().await
    }

    async fn done(&self) -> Job {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let job = self.updater().job();
            let launched = !self.launched().is_empty();
            if job.phase == Phase::Failed || job.phase == Phase::Install && launched {
                return job;
            }
            assert!(Instant::now() < until, "{job:?}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// A failure left the installation as it was.
    fn is_untouched(&self) {
        assert!(self.launched().is_empty());
        assert_eq!(self.updates(), Vec::<String>::new());
    }

    /// Packages and what the next start reads, in the folder of the updates.
    fn updates(&self) -> Vec<String> {
        let mut names = names(&self.data.join("updates"));
        names.retain(|name| name != "run.sh");
        names
    }

    fn package(&self, version: &str) -> Vec<u8> {
        fs::read(self.data.join("updates").join(package_name(version, ARCH))).unwrap()
    }

    /// Puts a backup there, a real database.
    async fn backup(&self, name: &str) -> PathBuf {
        let folder = self.data.join("backups");
        fs::create_dir_all(&folder).unwrap();
        self.store.backup(&folder.join(name)).await.unwrap();
        folder.join(name)
    }
}

fn names(folder: &Path) -> Vec<String> {
    let files = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut names: Vec<String> = files
        .map(|file| file.file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// The public key that is built in is the one releases are signed with.
#[test]
fn key_of_the_repository() {
    let file = include_str!("../../../../../tools/release-key.pub");
    assert_eq!(file.trim(), PUBLIC_KEY);
    let key = PublicKey::parse(PUBLIC_KEY.as_bytes()).unwrap();
    assert_eq!(key.id(), "9f3047f204fa2542");
}

#[tokio::test]
async fn status_and_upgrade() {
    let site = Site::of(&[("1.0.0", 1), ("1.1.0", 1), ("1.2.0-beta.1", 1)]);
    let here = site.installed("1.0.0", 1).await;
    let updater = here.updater();
    let latest = |view: &View| view.latest.as_ref().map(|entry| entry.version.clone());
    let seen = updater.status();
    assert!(seen.available);
    assert_eq!(latest(&seen).unwrap(), "1.1.0");
    // No pre-release without the channel
    let versions: Vec<&str> = seen.releases.iter().map(|e| &*e.version).collect();
    assert_eq!(versions, ["1.1.0", "1.0.0"]);
    let with_prereleases = Preferences {
        prerelease: Some(true),
        ..Preferences::default()
    };
    updater.set(with_prereleases).await.unwrap();
    assert_eq!(latest(&updater.status()).unwrap(), "1.2.0-beta.1");
    let skip = Preferences {
        skip: Some("1.2.0-beta.1".into()),
        ..Preferences::default()
    };
    updater.set(skip).await.unwrap();
    assert!(!updater.status().available);

    updater.install("1.1.0", false).unwrap();
    // How long since it started, measured by the NAS
    assert!(updater.job().elapsed.is_some_and(|seconds| seconds < 5));
    assert_eq!(updater.install("1.1.0", false), Err(Refused::Busy));
    let job = here.done().await;
    assert_eq!((job.phase, job.error), (Phase::Install, ""));
    let mut job = serde_json::to_value(&job).unwrap();
    assert!(job["elapsed"].take().as_u64().unwrap() < 60);
    let expected =
        json!({ "phase": "install", "target": "1.1.0", "done": 13, "total": 13, "elapsed": null });
    assert_eq!(job, expected);
    let launched = here.launched();
    assert_eq!(launched, [here.data.join("updates/run.sh")]);
    let script = fs::read_to_string(&launched[0]).unwrap();
    for part in [
        "DownloadCenter.sh' stop\n",
        "DownloadCenter_1.1.0_x86_64.qpkg'\n",
        "DownloadCenter.sh\" start\n",
    ] {
        assert!(script.contains(part), "{part}: {script}");
    }
    assert!(!script.contains("restored"));
    assert_eq!(here.package("1.1.0"), b"package 1.1.0");
    // A backup before every update
    let backups = names(&here.data.join("backups"));
    assert_eq!(backups, [format!("dc-1.0.0-s1-{NOW}.db")]);

    // The next one starts: the update is recorded as done, and stays so
    let here = Installed {
        version: "1.1.0",
        ..here
    };
    let here = here.open().await.open().await;
    let seen = here.updater().status();
    let last = json!({ "from": "1.0.0", "to": "1.1.0", "ok": true, "at": NOW });
    assert_eq!(serde_json::to_value(&seen.last).unwrap(), last);
    assert!(!here.data.join("updates/state.json").exists());
    // So do the settings and the feed
    assert!(seen.prerelease && seen.auto_check && seen.skip == "1.2.0-beta.1");
    assert_eq!((seen.releases.len(), seen.checked_at), (3, NOW));
    assert_eq!(seen.job, Job::default());
}

/// `GET /update` as version 1.5.1 answered it.
#[tokio::test]
async fn shape_of_the_answer() {
    let site = Site::of(&[("0.9.0", 1), ("1.0.0", 2)]);
    let here = site.installed("1.0.0", 2).await;
    let old = |needs_restore| {
        json!({
            "version": "0.9.0", "date": "2026-10-03", "prerelease": false, "notes": "notes 0.9.0",
            "url": "", "schema": 1, "relation": "older", "size": 13, "installable": true,
            "needs_restore": needs_restore,
        })
    };
    let mut current = old(false);
    current["version"] = json!("1.0.0");
    current["notes"] = json!("notes 1.0.0");
    current["schema"] = json!(2);
    current["relation"] = json!("current");
    current["installable"] = json!(false);
    let seen = serde_json::to_value(here.updater().status()).unwrap();
    let expected = json!({
        "current": "1.0.0", "arch": "x86_64", "schema": 2, "auto_check": true,
        "prerelease": false, "skip": "", "checked_at": NOW,
        "feed": format!("file://{}/updates.json", site.folder.0.display()),
        "latest": null, "available": false, "releases": [current, old(true)],
        "job": { "phase": "" }, "last": null,
    });
    assert_eq!(seen, expected);
    // With a backup the entry says from when
    here.backup("dc-0.9.0-s1-1700000000.db").await;
    let seen = here.updater().status();
    assert_eq!(seen.releases[1].backup_at, Some(1_700_000_000));
}

/// A pre-release is one by its version, which is signed, not by what the feed
/// says. Entries whose version is none are not there at all.
#[tokio::test]
async fn versions_of_the_feed() {
    let mut site = Site::of(&[("1.0.0", 1), ("1.1.0", 1), ("1.2.0-beta.1", 1)]);
    let mut odd = site.feed[0].clone();
    odd.version = "9.9.9$(id)".into();
    site.feed.insert(0, odd);
    let here = site.installed("1.0.0", 1).await;
    let seen = here.updater().status();
    assert_eq!(seen.latest.unwrap().version, "1.1.0");
    assert_eq!(seen.releases.len(), 2);
    for version in ["9.9.9$(id)", "1.0", "", "1.3.0"] {
        let refused = here.updater().install(version, false);
        assert_eq!(refused, Err(Refused::NotFound), "{version}");
    }
    let same = here.updater().install("1.0.0", false);
    assert_eq!(same, Err(Refused::Same));
    // A version somebody built is offered nothing
    let here = site.installed("dev", 1).await;
    let seen = here.updater().status();
    assert!(seen.latest.is_none() && !seen.available);
    let none = Installed::new("1.0.0", 1).open().await;
    let refused = none.updater().install("1.1.0", false);
    assert_eq!(refused, Err(Refused::NotFound));
}

/// What is not signed is not installed, whatever the feed says about it.
#[tokio::test]
async fn only_what_is_signed() {
    let site = || Site::of(&[("1.0.0", 1), ("1.1.0", 1)]);
    let failed = async |site: Site, key| {
        let here = site.installed("1.0.0", 1).await;
        let here = Installed { key, ..here }.open().await;
        let job = here.install("1.1.0", false).await;
        assert_eq!((job.phase, job.at), (Phase::Failed, Some(NOW)), "{job:?}");
        assert_eq!(job.elapsed, None);
        here.is_untouched();
        assert_eq!(names(&here.data.join("backups")), Vec::<String>::new());
        // It can be tried again
        here.updater().install("1.1.0", false).unwrap();
        (job.error, job.detail)
    };
    let (_, ours) = test_key("release");
    let (other_key, other) = test_key("somebody else");
    let name = package_name("1.1.0", ARCH);

    let (step, detail) = failed(site(), other).await;
    assert_eq!(step, "signature");
    assert!(detail.contains("was made with key"), "{detail}");
    let (step, _) = failed(site(), "no key").await;
    assert_eq!(step, "signature");
    let site_of_other = site();
    let sums = fs::read(site_of_other.file("1.1.0", SUMS_NAME)).unwrap();
    fs::write(
        site_of_other.file("1.1.0", SIGNATURE_NAME),
        other_key.sign(&sums),
    )
    .unwrap();
    assert_eq!(failed(site_of_other, ours).await.0, "signature");

    let list = site();
    fs::write(list.file("1.1.0", SUMS_NAME), [&sums[..], b"\n"].concat()).unwrap();
    assert_eq!(failed(list, ours).await.0, "signature");

    let package = site();
    fs::write(package.file("1.1.0", &name), "package 1.1.X").unwrap();
    let (step, detail) = failed(package, ours).await;
    assert_eq!(step, "hash");
    assert!(detail.starts_with(&format!("{name}: SHA-256 ")), "{detail}");

    let info = site();
    fs::write(
        info.file("1.1.0", INFO_NAME),
        r#"{"version":"1.1.0","schema":9}"#,
    )
    .unwrap();
    let (step, detail) = failed(info, ours).await;
    assert_eq!(
        (step, &*detail),
        ("hash", "release.json does not match SHA256SUMS")
    );

    // The files of another release, signed as they are
    let mut older = site();
    let (from, to) = (older.feed[1].clone(), &mut older.feed[0]);
    (to.sums_url, to.sig_url) = (from.sums_url, from.sig_url);
    let (step, detail) = failed(older, ours).await;
    assert_eq!((step, &*detail), ("hash", "release.json is for 1.0.0"));

    // Another package of the same release
    let mut package = site();
    let asset = package.feed[0].assets.get_mut(ARCH).unwrap();
    asset.name = package_name("1.1.0", "arm_64");
    let (step, detail) = failed(package, ours).await;
    assert_eq!(step, "hash");
    assert_eq!(
        detail,
        "DownloadCenter_1.1.0_arm_64.qpkg is not in SHA256SUMS"
    );
}

/// From 2.0.0 on a release says that it is one: packages made to try the
/// updater are signed too.
#[tokio::test]
async fn releases_for_everybody() {
    for (version, info, expected) in [
        (
            "2.0.0",
            Some(r#"{"version":"2.0.0","schema":2,"channel":"release"}"#),
            None,
        ),
        (
            "2.0.0",
            Some(r#"{"version":"2.0.0","schema":2}"#),
            Some("does not say that 2.0.0 is"),
        ),
        (
            "2.0.0",
            Some(r#"{"version":"2.0.0","schema":2,"channel":"test"}"#),
            Some("does not say that 2.0.0 is"),
        ),
        ("2.0.0", Some("{"), Some("EOF")),
        ("2.0.0", None, Some("release.json is not in SHA256SUMS")),
        ("1.9.0", Some("{"), None),
        ("1.9.0", None, None),
    ] {
        let mut site = Site::new();
        site.publish(version, info, b"");
        let here = site.installed("1.5.1", 1).await;
        let job = here.install(version, false).await;
        match expected {
            None => assert_eq!(job.phase, Phase::Install, "{version} {info:?} {job:?}"),
            Some(text) => {
                assert_eq!((job.phase, job.error), (Phase::Failed, "hash"));
                assert!(job.detail.contains(text), "{info:?}: {}", job.detail);
                here.is_untouched();
            }
        }
    }
}

#[tokio::test]
async fn going_back_needs_a_backup_and_consent() {
    let site = Site::of(&[("0.9.0", 1), ("1.0.0", 2), ("1.1.0", 2)]);
    let here = site.installed("1.1.0", 2).await;
    let updater = here.updater();
    let entry = |version: &str| {
        let seen = updater.status().releases;
        seen.into_iter().find(|e| e.version == version).unwrap()
    };
    assert!(entry("0.9.0").needs_restore && entry("0.9.0").backup_at.is_none());
    assert!(!entry("1.0.0").needs_restore);
    assert_eq!(updater.install("0.9.0", true), Err(Refused::NoBackup));
    // A backup of a layout that 0.9.0 cannot read is none
    here.backup("dc-1.0.0-s2-1700000001.db").await;
    assert_eq!(updater.install("0.9.0", true), Err(Refused::NoBackup));
    here.backup("dc-0.9.0-s1-1700000000.db").await;
    let refused = updater.install("0.9.0", false);
    assert_eq!(refused, Err(Refused::RestoreRequired));
    let job = here.install("0.9.0", true).await;
    assert_eq!(job.phase, Phase::Install, "{job:?}");
    let script = fs::read_to_string(&here.launched()[0]).unwrap();
    assert!(script.contains("'dc-0.9.0-s1-1700000000.db'"));
    assert!(script.contains("restored the database"));
    let state = fs::read_to_string(here.data.join("updates/state.json")).unwrap();
    let backup = here.data.join("backups/dc-0.9.0-s1-1700000000.db");
    let expected = json!({ "from": "1.1.0", "to": "0.9.0", "restore": backup, "started": NOW });
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&state).unwrap(),
        expected
    );
    // The other version says how it went, as this one does
    let there = Installed {
        version: "0.9.0",
        ..here
    }
    .open()
    .await;
    let last = there.updater().status().last.unwrap();
    assert!(last.ok && last.restored);
}

/// A feed that hides a change of the database does not get it replaced: the
/// signed layout decides, before anything is downloaded.
#[tokio::test]
async fn the_feed_does_not_decide_about_the_database() {
    let mut site = Site::of(&[("0.9.0", 1), ("1.0.0", 2)]);
    for release in &mut site.feed {
        release.schema = 2;
    }
    let here = site.installed("1.0.0", 2).await;
    let job = here.install("0.9.0", false).await;
    assert_eq!((job.phase, job.error), (Phase::Failed, "backup"));
    assert_eq!(job.detail, "going back needs the database backup restored");
    here.is_untouched();
    let job = here.install("0.9.0", true).await;
    assert_eq!((job.phase, job.error), (Phase::Failed, "backup"));
    assert!(job.detail.contains("there is none"));
    here.is_untouched();
    // The other way round it asks for more than is needed, and restores nothing
    let mut site = Site::of(&[("0.9.0", 2), ("1.0.0", 2)]);
    site.feed[1].schema = 1;
    let here = site.installed("1.0.0", 2).await;
    here.backup("dc-0.9.0-s1-1700000000.db").await;
    let job = here.install("0.9.0", true).await;
    assert_eq!(job.phase, Phase::Install);
    let script = fs::read_to_string(&here.launched()[0]).unwrap();
    assert!(!script.contains("restored"));
}

/// The project's feed only gets files of the project's releases, and no files
/// of this NAS.
#[tokio::test]
async fn only_the_projects_files() {
    let site = Site::of(&[("1.0.0", 1), ("1.1.0", 1)]);
    let official = async |feed: String| {
        let here = Installed::new("1.0.0", 1);
        let mut batch = Batch::new();
        batch.set_meta("update_feed_cache", feed);
        here.store.write(batch).await.unwrap();
        here.open().await
    };
    let here = official(site.write()).await;
    let seen = here.updater().status();
    assert!(seen.feed.is_empty() && !seen.available && seen.releases.len() == 2);
    let refused = here.updater().install("1.1.0", false);
    assert_eq!(refused, Err(Refused::NoPackage));

    let mut site = Site::of(&[("1.0.0", 1), ("1.1.0", 1)]);
    let release = &mut site.feed[0];
    let base = "https://github.com/tasict/DownloadCenter/releases/download/v1.1.0/";
    release.assets.get_mut(ARCH).unwrap().url = format!("{base}x.qpkg");
    let here = official(site.write()).await;
    assert!(here.updater().status().available);
    let job = here.install("1.1.0", false).await;
    assert_eq!((job.phase, job.error), (Phase::Failed, "download"));
    assert_eq!(job.detail, "release files outside the project's releases");
    // Nothing of this NAS is read, and nobody else is asked
    let failed = here.updater().check().await;
    assert_eq!(failed, Err(CheckFailed));
    let seen = here.updater().status();
    assert_eq!(seen.check_error, "tasict.github.io: no such host");
    assert_eq!(seen.releases.len(), 2);
}

#[tokio::test]
async fn reading_the_feed() {
    let site = Site::of(&[("1.0.0", 1), ("1.1.0", 1)]);
    let text = site.write();
    let server = Server::start(move |asked| match asked.path() {
        "/updates.json" => Answer::ok(&text),
        "/moved" => Answer::redirect("/updates.json?key=secret"),
        "/round" => Answer::redirect("/round"),
        "/other" => Answer::ok(r#"{"schema":2,"releases":[]}"#),
        "/large" => Answer::ok(vec![b' '; (4 << 20) + 1]),
        _ => Answer::new(503, &[], "down"),
    })
    .await;
    let read = async |url: &str| {
        let here = Installed::new("1.0.0", 1);
        here.feed(url);
        let here = here.open().await;
        let _ = here.updater().check().await;
        let seen = here.updater().status();
        assert_eq!(seen.checked_at, NOW);
        (seen.releases.len(), seen.check_error)
    };
    let good = (2, String::new());
    assert_eq!(read(&server.url("/updates.json")).await, good);
    assert_eq!(read(&server.url("/moved")).await, good);
    for (path, expected) in [
        // Neither the path nor the query is in it
        ("/gone?key=secret", "127.0.0.1: HTTP 503"),
        ("/round", "127.0.0.1: too many redirects"),
        ("/other", "unknown updates.json schema 2"),
        ("/large", "127.0.0.1: the answer is too large"),
    ] {
        assert_eq!(read(&server.url(path)).await, (0, expected.to_owned()));
    }
    for url in ["ftp://127.0.0.1/", "/etc/passwd", "gopher:x"] {
        let expected = "the address is not an https one";
        assert_eq!(read(url).await, (0, expected.to_owned()), "{url}");
    }
    let agent = server.asked()[0].header("user-agent").unwrap().to_owned();
    assert_eq!(agent, "DownloadCenter/1.0.0");

    // The proxy of the notifications is used, and when it cannot be reached
    // nothing goes out
    let nobody = Profile {
        id: "p".into(),
        name: "nobody".into(),
        kind: ProxyKind::Http,
        host: "127.0.0.1".into(),
        port: 1,
        user: String::new(),
        password: String::new(),
        sites: String::new(),
        no_proxy: String::new(),
        for_users: false,
    };
    let here = Installed::new("1.0.0", 1);
    here.feed(&server.url("/updates.json"));
    here.net.set_proxies(Proxies {
        profiles: vec![nobody],
        notifications: "p".into(),
        ..Proxies::default()
    });
    let here = here.open().await;
    let before = server.count();
    here.updater().check().await.unwrap_err();
    assert_eq!(server.count(), before);
    let error = here.updater().status().check_error;
    assert_eq!(error, "127.0.0.1: the proxy cannot be reached");
}

#[tokio::test]
async fn looks_twice_a_day() {
    let site = Site::of(&[("1.0.0", 1), ("1.1.0", 1)]);
    let text = site.write();
    let server = Server::start(move |_| Answer::ok(&text)).await;
    let here = Installed::new("1.0.0", 1);
    here.feed(&server.url("/"));
    let here = here.open().await;
    let mut pruned = 0;
    let mut tick = async |seconds: i64| {
        here.now.fetch_add(seconds, Ordering::SeqCst);
        here.updater().tick(&mut pruned).await;
        server.count()
    };
    assert_eq!(tick(0).await, 1);
    assert_eq!(tick(12 * 3600 - 1).await, 1);
    assert_eq!(tick(1).await, 2);
    // A clock that was wrong does not hold it up for years
    assert_eq!(tick(-400 * 86_400).await, 3);
    let off = Preferences {
        auto_check: Some(false),
        ..Preferences::default()
    };
    here.updater().set(off).await.unwrap();
    assert_eq!(tick(86_400).await, 3);
    assert!(!here.updater().status().auto_check);
}

#[tokio::test]
async fn how_an_update_went() {
    let here = Installed::new("1.0.0", 1);
    let state = here.data.join("updates/state.json");
    fs::create_dir_all(state.parent().unwrap()).unwrap();
    let log: Vec<String> = (0..50).map(|n| format!("line {n}")).collect();
    let log = [log.join("\n").as_bytes(), b" \xff\n"].concat();
    fs::write(here.data.join("logs/update.log"), log).unwrap();
    // As version 1.5.1 writes it
    let text = r#"{"from":"1.0.0","to":"1.1.0","restore":"/x/dc-1.0.0-s1-1.db","started":5}"#;
    fs::write(&state, text).unwrap();
    // As long as it is not stored the next start has it again
    here.faults.fail_commits(1);
    let here = here.open().await;
    assert!(state.exists());
    let here = here.open().await;
    assert!(!state.exists());
    let here = here.open().await;
    let last = here.updater().status().last.unwrap();
    assert!(!last.ok && !last.restored);
    assert_eq!((&*last.from, &*last.to, last.at), ("1.0.0", "1.1.0", NOW));
    let lines: Vec<&str> = last.log.lines().collect();
    assert_eq!(
        (lines.len(), lines[0], lines[19]),
        (20, "line 30", "line 49 \u{fffd}")
    );
    let text = here.store.read(|db| db.meta("update_last")).await.unwrap();
    assert_eq!(serde_json::from_str::<Last>(&text.unwrap()).unwrap(), last);
    // What cannot be read says nothing and does not come back
    fs::write(&state, "{").unwrap();
    let here = here.open().await;
    assert!(!state.exists());
    assert_eq!(here.updater().status().last.unwrap(), last);
}

/// The same way as `update_dryrun` takes it: a release signed with the key of
/// the test goes all the way to a script that nobody runs.
#[tokio::test]
async fn dry_run() {
    let site = Site::of(&[("1.0.0", 1), ("2.0.0", 2)]);
    let here = site.installed("1.0.0", 1).await;
    fs::write(here.data.join("update_dryrun"), "").unwrap();
    let here = here.open().await;
    here.updater().install("2.0.0", false).unwrap();
    let until = Instant::now() + Duration::from_secs(20);
    while here.updater().job().phase != Phase::Install {
        assert!(Instant::now() < until, "{:?}", here.updater().job());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(here.launched().is_empty());
    assert_eq!(here.package("2.0.0"), b"package 2.0.0");
    let script = fs::read(here.data.join("updates/run.sh")).unwrap();
    let package = here.data.join("updates/DownloadCenter_2.0.0_x86_64.qpkg");
    let expected = script::old_script(&here.root, &here.data, &package, "1.0.0", "2.0.0");
    assert_eq!(String::from_utf8(script).unwrap(), expected);
}

/// The installer that cannot be started leaves nothing behind.
#[tokio::test]
async fn no_installer() {
    let site = Site::of(&[("1.0.0", 1), ("1.1.0", 1)]);
    let here = site.installed("1.0.0", 1).await;
    let setup = Setup {
        net: here.net.clone(),
        store: here.store.clone(),
        root: &here.root,
        data: &here.data,
        version: "1.0.0",
    };
    let inside = Inside {
        key: here.key,
        schema: 1,
        launch: Arc::new(|_| Err(io::Error::other("no shell"))),
        ..Inside::default()
    };
    let updater = Updater::with(setup, inside).await.unwrap();
    let here = Installed {
        updater: Some(updater),
        ..here
    };
    let job = here.install("1.1.0", false).await;
    assert_eq!((job.error, &*job.detail), ("install", "no shell"));
    here.is_untouched();
}

/// Steps that cannot write. The database and what is installed stay.
#[tokio::test]
async fn what_cannot_be_written() {
    let site = Site::of(&[("1.0.0", 1), ("1.1.0", 1)]);
    for (blocked, step) in [
        ("updates", "download"),
        ("backups", "backup"),
        ("updates/run.sh", "install"),
        ("updates/state.json", "install"),
    ] {
        let here = site.installed("1.0.0", 1).await;
        let path = here.data.join(blocked);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if blocked.contains('/') {
            // A folder that is not empty, where the file belongs
            fs::create_dir_all(path.join("x")).unwrap();
        } else {
            fs::write(&path, "").unwrap();
        }
        let job = here.install("1.1.0", false).await;
        assert_eq!((job.phase, job.error), (Phase::Failed, step), "{job:?}");
        assert!(here.launched().is_empty());
        let left: Vec<String> = names(&here.data.join("updates"));
        assert!(!left.iter().any(|name| name.contains(".qpkg")), "{left:?}");
        assert!(!left.iter().any(|name| name.ends_with(".new")), "{left:?}");
        here.store.read(|db| db.meta("x")).await.unwrap();
    }
}

#[tokio::test]
async fn damaged_feeds() {
    let site = Site::of(&[
        ("0.9.0", 1),
        ("1.0.0", 2),
        ("1.1.0", 2),
        ("1.2.0-beta.1", 2),
    ]);
    let feed = site.write();
    let here = Installed::new("1.0.0", 2);
    let file = here.data.join("feed");
    here.feed(&format!("file://{}", file.display()));
    let here = here.open().await;
    let mut texts = Vec::new();
    vectors::damaged(&[feed.into_bytes()], 300, |text| texts.push(text.to_vec()));
    let mut read = 0;
    for text in texts {
        fs::write(&file, text).unwrap();
        if here.updater().check().await.is_ok() {
            read += 1;
            let seen = here.updater().status();
            for entry in &seen.releases {
                // Nothing that starts here can end well: nothing fits any more
                let _ = here.updater().install(&entry.version, false);
            }
        }
    }
    assert!(read > 5, "{read}");
}
