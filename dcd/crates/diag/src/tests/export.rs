use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::SystemTime;

use dcd_core::{Proxy, ProxyProfile};
use dcd_qts::{Place, Qts};
use dcd_store::{AccountRow, Batch, ChannelRow, FileRow, LinkRow, Store, TaskRow};
use dcd_sys::LocalTime;
use flate2::read::DeflateDecoder;

use crate::{Diagnostics, Export, Facts, Setup, system};

const HASH: &str = "fedcba9876543210fedcba9876543210fedcba98";
const GONE: &str = "00112233445566778899aabbccddeeff00112233";

/// A small NAS in a folder.
struct Nas(PathBuf);

impl Nas {
    fn new() -> Nas {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let folder = format!("dcd-diag-{}-{number}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        let _ = fs::remove_dir_all(&folder);
        for path in ["data/logs", "data/run", "data/torrents", "etc/logs", "bin"] {
            fs::create_dir_all(folder.join(path)).unwrap();
        }
        Nas(folder)
    }

    fn write(&self, path: &str, text: &str) {
        fs::write(self.0.join(path), text).unwrap();
    }

    async fn open(&self) -> (Diagnostics, Store) {
        let store = Store::open(&self.0.join("data/dc.db")).unwrap();
        let setup = Setup {
            store: store.clone(),
            qts: Qts::new(Place {
                root: self.0.clone(),
                ..Place::default()
            }),
            package: self.0.clone(),
            data: self.0.join("data"),
        };
        let diagnostics = Diagnostics::at(setup, self.0.clone()).await.unwrap();
        (diagnostics, store)
    }
}

impl Drop for Nas {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn now() -> String {
    system::stamp(LocalTime::now()).replace('-', "/")
}

/// The files in a ZIP file as its list at the end says, each checked with its
/// sizes and its sum.
fn files_in(zip: &[u8]) -> BTreeMap<String, String> {
    let short = |at: usize| usize::from(u16::from_le_bytes([zip[at], zip[at + 1]]));
    let long = |at: usize| u32::from_le_bytes(zip[at..at + 4].try_into().unwrap());
    let end = zip.len() - 22;
    assert_eq!(long(end), 0x0605_4b50);
    let mut at = long(end + 16) as usize;
    assert_eq!(at + long(end + 12) as usize, end);
    let mut files = BTreeMap::new();
    for _ in 0..short(end + 10) {
        assert_eq!(long(at), 0x0201_4b50);
        let (sum, packed, size) = (long(at + 16), long(at + 20) as usize, long(at + 24));
        let (name, place) = (short(at + 28), long(at + 42) as usize);
        let path = String::from_utf8(zip[at + 46..at + 46 + name].into()).unwrap();
        assert_eq!(long(place), 0x0403_4b50);
        assert_eq!(&zip[place + 30..place + 30 + name], path.as_bytes());
        let data = place + 30 + name + short(place + 28);
        assert_eq!(long(data + packed), 0x0807_4b50);
        assert_eq!(long(data + packed + 4), sum);
        let mut text = String::new();
        let mut content = DeflateDecoder::new(&zip[data..data + packed]);
        content.read_to_string(&mut text).unwrap();
        let mut check = flate2::Crc::new();
        check.update(text.as_bytes());
        assert_eq!((check.sum(), check.amount()), (sum, size));
        files.insert(path, text);
        at += 46 + name;
    }
    assert_eq!(at, end);
    files
}

async fn export(diagnostics: &Diagnostics, facts: Facts) -> BTreeMap<String, String> {
    let export = diagnostics.export(facts).await.unwrap().unwrap();
    let mut zip = Vec::new();
    export.write(&mut zip).unwrap();
    files_in(&zip)
}

#[tokio::test]
async fn nothing_of_what_was_downloaded_is_in_it() {
    let nas = Nas::new();
    let (diagnostics, store) = nas.open().await;
    let mut batch = Batch::new();
    batch.put_task(TaskRow {
        hash: HASH.into(),
        owner: "carol".into(),
        source: "https://media.example.net/private/Wedding%20Day.mp4?sig=s3cr3t".into(),
        name: "Wedding Day.mp4".into(),
        state: "downloading".into(),
        comment: "the best day".into(),
        caller: "API:kitchen tablet".into(),
        temp_dir: "/share/CACHEDEV1_DATA/Public/Family".into(),
        ..TaskRow::default()
    });
    batch.put_files(
        HASH,
        vec![FileRow {
            path: "Album one/Speech.mov".into(),
            ..FileRow::default()
        }],
    );
    batch.put_task(TaskRow {
        hash: GONE.into(),
        owner: "li".into(),
        source: "magnet:?xt=urn:btih:00112233445566778899aabbccddeeff00112233&dn=Quiet+Film&tr=http%3A%2F%2Ftr.example.org%2Fkey123%2Fannounce".into(),
        name: "Quiet Film".into(),
        removed_at: 1,
        ..TaskRow::default()
    });
    batch.put_account(AccountRow {
        id: "1".into(),
        owner: "carol".into(),
        kind: "site".into(),
        host: "intranet".into(),
        username: "caro.line".into(),
        enabled: true,
        info: "{}".into(),
        created_at: 0,
    });
    batch.put_channel(ChannelRow {
        id: "c".into(),
        owner: "carol".into(),
        service: "ntfy".into(),
        name: "living room".into(),
        config: r#"{"server":"https://ntfy.example.org","topic":"family-topic","lang":"ENG"}"#
            .into(),
        events: "[]".into(),
        operate: false,
        scope: "own".into(),
        quiet: String::new(),
        digest: 0,
        template: String::new(),
        enabled: true,
        fail_count: 0,
        state: "{}".into(),
        created_at: 0,
    });
    batch.put_link(LinkRow {
        channel_id: "c".into(),
        chat_user: "chat777".into(),
        qts_user: "carol".into(),
        scopes: "[]".into(),
        created_at: 0,
    });
    store.write(batch).await.unwrap();

    let now = now();
    nas.write(
        "data/logs/dcd.log",
        &format!(
            "{now} core: task {HASH} from https://media.example.net/private/Wedding%20Day.mp4?sig=s3cr3t\n\
             {now} core: moving Wedding Day.mp4 (the best day) for carol into Album one/Speech.mov\n\
             {now} core: Quiet Film of li, tracker http://tr.example.org/key123/announce: 403\n\
             {now} api: kitchen tablet from 10.1.2.3, ::ffff:10.1.2.4, caro.line at intranet\n\
             {now} notify: living room: https://ntfy.example.org/family-topic: chat777\n\
             {now} proxy squid.home of office with uncle\n\
             2020/01/01 00:00:00 an old line\n"
        ),
    );
    nas.write(
        "data/logs/dc-bt.log",
        &format!("{now} dc-bt: {HASH}: data in /share/CACHEDEV1_DATA/Public/Family/x\n"),
    );
    nas.write("data/logs/other.log", &format!("{now} not one of ours\n"));
    nas.write(
        "etc/logs/kmsg",
        &format!(
            "{} +08:00 <3> [1.2] Out of memory: Killed process 77 (dc-bt) total-vm:1kB\n\
             {} +08:00 <3> [1.3] Out of memory: Killed process 78 (mysqld) total-vm:1kB\n",
            now.replace('/', "-"),
            now.replace('/', "-")
        ),
    );
    nas.write("data/run/dcd.pid", "4711\n");
    for (pid, name, parent) in [
        (90, "dc-dl", 1),
        (91, "dc-dl", std::process::id()),
        (92, "sh", 1),
    ] {
        let kib = pid * 1024;
        fs::create_dir_all(nas.0.join(format!("proc/{pid}"))).unwrap();
        nas.write(
            &format!("proc/{pid}/status"),
            &format!("Name:\t{name}\nPPid:\t{parent}\nRssAnon:\t {kib} kB\nRssFile:\t 9216 kB\n"),
        );
    }
    let mut proxy = Proxy::default();
    proxy.profiles.push(ProxyProfile {
        name: "office".into(),
        host: "squid.home".into(),
        user: "uncle".into(),
        ..ProxyProfile::default()
    });
    let facts = Facts {
        version: "2.0.0",
        memory_profile: "normal",
        history_days: 90,
        engines: vec![("dc-dl", "running"), ("dc-bt", "not running")],
        proxy,
    };
    let files = export(&diagnostics, facts).await;

    let names: Vec<_> = files.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        [
            "DownloadCenter-logs/dc-bt.log.txt",
            "DownloadCenter-logs/dcd.log.txt",
            "DownloadCenter-logs/kernel-oom.txt",
            "DownloadCenter-logs/summary.txt",
            "DownloadCenter-logs/system-log.txt",
        ]
    );
    let text: String = files.values().map(|text| text.as_str()).collect();
    for secret in [
        "Wedding",
        "best day",
        "media.example",
        "s3cr3t",
        "carol",
        HASH,
        GONE,
        "10.1.2",
        "Album",
        "Speech",
        "Quiet",
        "tr.example",
        "key123",
        "kitchen",
        "caro.line",
        "intranet",
        "living",
        "ntfy",
        "family-topic",
        "chat777",
        "squid",
        "office",
        "uncle",
        "Family",
        "mysqld",
        "an old line",
        "not one of ours",
        " li,",
    ] {
        assert!(!text.contains(secret), "{secret} is in it:\n{text}");
    }
    let code = diagnostics.code(HASH);
    assert!(text.contains(&format!(
        "core: task <task {code}> from <link of task {code}>"
    )));
    assert!(text.contains("Killed process 77 (dc-bt) total-vm:1kB"));
    assert!(text.contains("(no QTS system log)\n"));
    let summary = &files["DownloadCenter-logs/summary.txt"];
    for line in [
        "Download Center 2.0.0, diagnostic export of ",
        "memory profile normal\n",
        "pid file 4711, ready (none)\n",
        "Last time dcd did not stop cleanly: none recorded\n",
        "dc-dl: not installed, running; 91 MiB of memory, and 9 MiB of files it has open ",
        "dc-bt: not installed, not running\n",
        "Tasks: downloading 1\n",
        "Task history: 90 days",
        "  dcd.log: ",
        "\nExport: 1 lines older than 90 days left out; ",
    ] {
        assert!(summary.contains(line), "{line:?} is not in\n{summary}");
    }
}

#[tokio::test]
async fn a_code_leads_back_to_its_task_for_ever() {
    let nas = Nas::new();
    let (diagnostics, store) = nas.open().await;
    let mut batch = Batch::new();
    for (hash, removed_at) in [(HASH, 0), (GONE, 5)] {
        batch.put_task(TaskRow {
            hash: hash.into(),
            removed_at,
            ..TaskRow::default()
        });
    }
    store.write(batch).await.unwrap();
    let code = diagnostics.code(HASH);
    assert_eq!(code.len(), 8);
    let found = diagnostics
        .find(&format!(" {} ", code.to_uppercase()))
        .await;
    let found = found.unwrap().unwrap();
    assert_eq!((found.id.as_str(), found.removed_at), (HASH, 0));
    let gone = diagnostics.find(&diagnostics.code(GONE)).await.unwrap();
    assert_eq!(gone.unwrap().removed_at, 5);
    for nothing in ["", "0000000", "zzzzzzzz", "00000000"] {
        assert_eq!(diagnostics.find(nothing).await.unwrap(), None);
    }

    let secret = store.read(|db| db.secret("diag_key")).await.unwrap();
    assert_eq!(secret.unwrap().len(), 64);
    store.close();
    drop((diagnostics, store));
    let (diagnostics, _store) = nas.open().await;
    assert_eq!(diagnostics.code(HASH), code);
}

#[tokio::test]
async fn there_is_one_export_at_a_time() {
    let nas = Nas::new();
    let (diagnostics, _store) = nas.open().await;
    let first = diagnostics.export(Facts::default()).await.unwrap();
    assert!(first.is_some());
    assert!(
        diagnostics
            .export(Facts::default())
            .await
            .unwrap()
            .is_none()
    );
    // Somebody who breaks the download off does not keep the others from it
    drop(first);
    assert!(
        diagnostics
            .export(Facts::default())
            .await
            .unwrap()
            .is_some()
    );
}

/// QTS's own log is a database that QTS writes to meanwhile.
#[tokio::test]
async fn the_entries_of_the_service_script_are_in_it() {
    let nas = Nas::new();
    let file = nas.0.join("etc/logs/event.log");
    assert!(system::events(&nas.0).contains("no QTS system log"));
    fs::write(&file, "not a database").unwrap();
    assert!(system::events(&nas.0).contains("cannot be read"));
    fs::remove_file(&file).unwrap();
    let time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let time = time.unwrap().as_secs();
    let db = rusqlite::Connection::open(&file).unwrap();
    db.execute_batch(&format!(
        "CREATE TABLE NASLOG_EVENT (event_id INTEGER PRIMARY KEY, event_timet INTEGER, event_type INTEGER, event_desc TEXT);
         INSERT INTO NASLOG_EVENT VALUES (1, {time}, 1, '[DownloadCenter] dcd restarted by the watchdog.');
         INSERT INTO NASLOG_EVENT VALUES (2, {time}, 0, '[Download Center] \"Film\" is complete');
         INSERT INTO NASLOG_EVENT VALUES (3, {time}, 0, '[Users] carol logged in');
         INSERT INTO NASLOG_EVENT VALUES (4, 0, 0, x'ff');"
    ))
    .unwrap();
    let events = system::events(&nas.0);
    let (_, text) = events.split_at(19);
    assert_eq!(
        text,
        " warning [DownloadCenter] dcd restarted by the watchdog.\n"
    );
}

#[test]
fn the_file_is_called_by_its_time() {
    let name = Export::file_name("2.0.0");
    assert!(name.starts_with("DownloadCenter-logs-2.0.0-20"), "{name}");
    assert!(Path::new(&name).extension().is_some_and(|e| e == "zip"));
}
