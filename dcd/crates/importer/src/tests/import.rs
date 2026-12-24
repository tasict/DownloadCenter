//! What is there after an import.

use std::fs;
use std::path::Path;

use dcd_store::TaskRow;
use dcd_torrent::link::url_id;
use serde_json::{Value, json};

use super::world::{ALICE, BEGAN, Bt, Ground, Package, Row, World, folder, hash, put, torrent};
use crate::{OfficialPackage, Refused, Request};

const SITE: &str = "http://files.example/s/";
const LOST: &str = "Skipped a torrent task whose official .torrent file was not found";
const UNSUPPORTED: &str = "Skipped an unsupported task type (QQDL / Thunder / FlashGet)";
const PASSWORDS: &str = "The official version's site account passwords are encrypted and cannot be read. Sites and user names were imported; re-enter the passwords under Settings › Site accounts";

const ALL: Request = Request {
    settings: true,
    unfinished: true,
    completed: true,
    accounts: true,
    add_users: Vec::new(),
};

/// A task in each way that they are found in, on the first volume.
fn fill(ground: &Ground) {
    let package = Package::on(&ground.a);
    let share = ground.a.join("Download");
    let temp = |name: &str, id: &str| {
        let folder = format!("@DownloadStationTempFiles/admin/{name}.{id}");
        share.join(folder)
    };
    let row = |hash: &str, kind, source: &str, state| Row {
        hash: hash.to_owned(),
        kind,
        source: source.to_owned(),
        size: 40000.0,
        state,
        finished: if state == 5 { BEGAN + 60 } else { 0 },
        temp: "Download",
        ..Row::default()
    };
    let of_torrent = |name: &str, files: &[&str], state| {
        let torrent = torrent(name, files);
        package.torrent(&torrent);
        row(torrent.info_hash(), 0, &format!("{name}.torrent"), state)
    };

    let half = of_torrent("half", &["a", "b", "c"], 2);
    put(&temp("half.torrent", &half.hash).join("half/a"), "data");
    put(
        &package.folder.join(format!("{}.fastresume", half.hash)),
        "d",
    );
    package.task(&Row {
        hash: half.hash.to_uppercase(),
        ..half
    });
    package.task(&Row {
        uid: ALICE.into(),
        temp: "home/Download",
        ..of_torrent("fresh", &["a"], 3)
    });
    let picked = of_torrent("picked", &["a", "b", "c"], 0);
    put(
        &temp("picked.torrent", &picked.hash).join("picked/b"),
        "data",
    );
    package.files(&picked.hash, &[0, 1, 1]);
    package.task(&Row {
        move_to: "Media",
        ..picked
    });
    for file in ["a", "b"] {
        put(&ground.a.join("Web/seeding").join(file), [0; 40000]);
    }
    package.task(&Row {
        move_to: "Web",
        ..of_torrent("seeding", &["a", "b"], 100)
    });
    package.task(&of_torrent("ended", &["a"], 5));
    package.task(&row(&hash(1), 0, "lost.torrent", 2));
    let magnet = format!("magnet:?xt=urn:btih:{}&dn=magnet", hash(2));
    package.task(&row(&hash(2), 0, &magnet, 2));
    put(&temp("part.bin", &hash(3)).join("part.bin"), "data");
    package.task(&row(&hash(3), 2, &format!("{SITE}part.bin"), 2));
    package.task(&Row {
        uid: ALICE.into(),
        temp: "home/Download",
        ..row(&hash(4), 2, &format!("{SITE}new.bin"), 0)
    });
    package.task(&Row {
        move_to: "Media",
        ..row(&hash(5), 2, &format!("{SITE}done.bin"), 5)
    });
    // http://files.example/s/thunder.bin
    let thunder = "thunder://QUFodHRwOi8vZmlsZXMuZXhhbXBsZS9zL3RodW5kZXIuYmluWlo=";
    package.task(&row(&hash(6), 4, thunder, 2));
    package.task(&Row {
        uid: 1099,
        ..row(&hash(7), 2, &format!("{SITE}ghost.bin"), 2)
    });
    package.task(&row("../../x", 0, "odd.torrent", 2));
    package.task(&row(&hash(8), 9, "x", 2));

    package.account(ALICE.into(), "files.example", "alice", "secret", true);
    package.account(0, "www.example", "admin", "", false);
    package.account(1099, "files.example", "ghost", "x", true);
    ground
        .nas
        .setting("DownloadStation", "Install_Path", "/share/x");
    ground.nas.write(
        "etc/config/ds.conf",
        "[global]\ndown_folder = Media\nmove_folder = Download\n[bt]\nmax_num = 6\nport_from = 27405\nport_to = 27409\n",
    );
}

/// What is told by the test for each task of the list.
fn about(world: &World, row: &TaskRow) -> Value {
    let short = |path: &str| {
        let path = path.replace(&*world.a.to_string_lossy(), "a");
        path.replace(&*world.b.to_string_lossy(), "b")
            .replace(&row.hash, "ID")
    };
    let mut options: Value = serde_json::from_str(&row.options).unwrap();
    for option in options.as_object_mut().unwrap().values_mut() {
        if let Value::String(text) = option {
            *text = short(text);
        }
    }
    json!([
        row.owner,
        row.name,
        short(&row.temp_dir),
        short(&row.move_dir),
        short(&row.work_dir),
        options
    ])
}

#[tokio::test(flavor = "multi_thread")]
async fn everything_of_a_volume() {
    let Some(ground) = Ground::new() else { return };
    fill(&ground);
    let id = |name: &str, files: &[&str]| torrent(name, files).info_hash().to_owned();
    // The core leaves the torrents as they were added for as long as the engine
    // is not there
    let world = ground.world(Bt::Starting).await;
    assert!(world.importer.is_offered());
    let found = world.detect().await;
    assert_eq!(
        serde_json::to_value(&found).unwrap(),
        json!({
            "available": true,
            "official": {"enabled": false, "installed": true, "running": false},
            "settings": {"found": true},
            "volumes": [{"path": world.a, "tasks": 14, "unfinished": 12, "completed": 2, "accounts": 3}],
            "users_missing": ["ghost"],
            "warnings": null,
            "migrated": false,
        })
    );

    let done = world.import(ALL).await;
    assert_eq!(done.warnings, [LOST, UNSUPPORTED, PASSWORDS]);
    assert_eq!(
        serde_json::to_value(&done).unwrap(),
        json!({
            "settings": true,
            "tasks_added": 8,
            "tasks_skipped": 4,
            "history_added": 2,
            "accounts_added": 2,
            "users_added": 0,
            "warnings": [LOST, UNSUPPORTED, PASSWORDS],
            "time": done.time,
        })
    );
    let magnet = "magnet:?xt=urn:btih:ID&dn=magnet";
    let temp = "a/Download/@DownloadStationTempFiles/admin";
    let home = "a/homes/alice/Download";
    let own = "a/@DownloadCenterTemp/ID";
    for (position, (id, want)) in [
        (
            id("half", &["a", "b", "c"]),
            json!(["admin", "half", "a/Download", "", format!("{temp}/half.torrent.ID"), {
                "check": true, "guarded": true, "official": true,
                "resume_file": "a/.torrent/ID.fastresume",
            }]),
        ),
        (
            id("fresh", &["a"]),
            json!(["alice", "fresh", home, "", own, {"check": true, "guarded": true}]),
        ),
        (
            id("picked", &["a", "b", "c"]),
            json!(["admin", "picked", "a/Download", "b/Media", format!("{temp}/picked.torrent.ID"), {
                "check": true, "guarded": true, "official": true, "select": [1, 2],
            }]),
        ),
        (
            id("seeding", &["a", "b"]),
            json!(["admin", "seeding", "a/Web", "", own, {
                "check": true, "guarded": true, "adopt_from": "a/Web",
            }]),
        ),
        (
            hash(2),
            json!(["admin", "", "a/Download", "", own, {
                "check": true, "guarded": true, "magnet": magnet,
            }]),
        ),
        (
            url_id(format!("{SITE}part.bin")),
            json!(["admin", "", "a/Download", "", format!("{temp}/part.bin.{}", hash(3)), {
                "guarded": true, "official": true, "out": "part.bin",
            }]),
        ),
        (
            url_id(format!("{SITE}new.bin")),
            json!(["alice", "", home, "", own, {"guarded": true}]),
        ),
        (
            url_id(format!("{SITE}thunder.bin")),
            json!(["admin", "", "a/Download", "", own, {"guarded": true}]),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let row = world.row(&id).await;
        assert_eq!(about(&world, &row), want);
        assert_eq!(row.position, position as i64 + 1, "{want}");
        assert!(row.imported && row.caller == "DS" && row.removed_at == 0);
        assert_eq!((row.created_at, row.started_at), (BEGAN, BEGAN));
    }

    let ended = world.row(&id("ended", &["a"])).await;
    let done_url = world.row(&url_id(format!("{SITE}done.bin"))).await;
    for (row, path) in [
        (&ended, world.a.join("Download/ended")),
        (&done_url, world.b.join("Media/done.bin")),
    ] {
        assert_eq!(Path::new(&row.data_path), path);
        assert_eq!((&*row.state, row.finished_at), ("done", BEGAN + 60));
        assert!(row.imported && row.removed_at > 0);
    }
    assert_eq!(world.count().await, (8, 2));

    let settings = &world.core.snapshot().settings;
    let folder = |share: &Path| share.display().to_string();
    assert_eq!(settings.temp_dir, folder(&world.b.join("Media")));
    assert_eq!(settings.move_dir, folder(&world.a.join("Download")));

    // Nothing of it is done twice
    let found = world.detect().await;
    assert!(found.migrated && !found.available);
    assert_eq!(found.last.unwrap()["tasks_added"], 8);
    let again = world.import(ALL).await;
    assert_eq!((again.tasks_added, again.history_added), (0, 0));
    assert_eq!((again.tasks_skipped, again.accounts_added), (14, 0));
    assert_eq!(again.warnings, [LOST, UNSUPPORTED]);
    assert_eq!(world.count().await, (8, 2));
}

/// The data is somebody's: whatever happens to the import, it is as it was.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_official_is_changed() {
    let Some(ground) = Ground::new() else { return };
    fill(&ground);
    fn all(folder: &Path, list: &mut Vec<(String, Vec<u8>)>) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                all(&path, list);
            } else {
                list.push((path.display().to_string(), fs::read(&path).unwrap()));
            }
        }
        list.sort();
    }
    let look = |a: &Path| {
        let mut list = Vec::new();
        all(&a.join(".torrent"), &mut list);
        all(&a.join("Download/@DownloadStationTempFiles"), &mut list);
        list
    };
    let before = look(&ground.a);
    assert!(before.len() > 8, "{}", before.len());
    let world = ground.world(Bt::Starting).await;
    world.detect().await;
    world.import(ALL).await;
    assert_eq!(look(&world.a), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_what_was_asked_for() {
    for (request, tasks, accounts) in [
        (
            Request {
                completed: true,
                ..Request::default()
            },
            (0, 2),
            0,
        ),
        (
            Request {
                unfinished: true,
                ..Request::default()
            },
            (8, 0),
            0,
        ),
        (
            Request {
                accounts: true,
                ..Request::default()
            },
            (0, 0),
            2,
        ),
        (
            Request {
                settings: true,
                ..Request::default()
            },
            (0, 0),
            0,
        ),
        (Request::default(), (0, 0), 0),
    ] {
        let Some(ground) = Ground::new() else { return };
        fill(&ground);
        let world = ground.world(Bt::Up).await;
        let done = world.import(request.clone()).await;
        assert_eq!((done.tasks_added, done.history_added), tasks, "{request:?}");
        assert_eq!(world.count().await, tasks);
        assert_eq!(
            (done.accounts_added, done.settings),
            (accounts, request.settings)
        );
    }
}

/// Up to 1.5.1 the import ended there, and nobody was told.
#[tokio::test(flavor = "multi_thread")]
async fn without_an_engine_for_torrents_the_rest_is_taken_over() {
    let Some(ground) = Ground::new() else { return };
    fill(&ground);
    let world = ground.world(Bt::Missing).await;
    let done = world.import(ALL).await;
    let missing =
        "A task failed to import: This NAS cannot download torrents (the BT engine is missing)";
    // The one that is lost, and the one without an id, are left out for that
    let mut want = vec![missing; 5];
    want.extend([LOST, missing, UNSUPPORTED, PASSWORDS]);
    assert_eq!(done.warnings, want);
    assert_eq!((done.tasks_added, done.history_added), (3, 1));
    assert_eq!((done.tasks_skipped, done.accounts_added), (10, 2));
}

/// It is there, but takes its time: that is no reason to leave torrents out, or
/// a proxy.
#[tokio::test(flavor = "multi_thread")]
async fn an_engine_that_has_not_answered_yet() {
    let Some(ground) = Ground::new() else { return };
    fill(&ground);
    let conf = "[bt]\nproxy_type = 2\nproxy_hostname = proxy.example\n";
    ground.nas.write("etc/config/ds.conf", conf);
    let world = ground.world(Bt::Starting).await;
    let done = world.import(ALL).await;
    assert_eq!((done.tasks_added, done.tasks_skipped), (8, 4));
    assert_eq!(done.warnings, [LOST, UNSUPPORTED, PASSWORDS]);
    let profiles = &world.core.snapshot().settings.proxy.profiles;
    let hosts = profiles.iter().map(|profile| &*profile.host);
    assert_eq!(hosts.collect::<Vec<_>>(), ["proxy.example"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn accounts_that_may_use_download_center_from_now_on() {
    let Some(ground) = Ground::new() else { return };
    let package = Package::on(&ground.a);
    package.account(1003, "files.example", "joe", "", true);
    let world = ground.world(Bt::Up).await;
    let users = ["alice", "joe", "ghost"].map(str::to_owned).to_vec();
    let done = world.import(Request {
        add_users: users,
        ..Request::default()
    });
    let done = done.await;
    let warning = "Cannot add user ghost: QTS account not found";
    assert_eq!(
        (done.users_added, &*done.warnings),
        (1, &[warning.to_owned()][..])
    );
    let granted = |line: &String| line.starts_with("-A ");
    let calls = world.nas.calls().into_iter().filter(granted);
    let calls: Vec<String> = calls.collect();
    assert!(calls.len() == 1 && calls[0].contains("joe"), "{calls:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn accounts_have_an_end() {
    let Some(ground) = Ground::new() else { return };
    let package = Package::on(&ground.a);
    let long = "x".repeat(1100);
    package.account(ALICE.into(), "", "nowhere", "", true);
    package.account(ALICE.into(), &long, "too far", "", true);
    package.account(ALICE.into(), "files.example", &long, "", true);
    package.account(ALICE.into(), " Files.Example ", "same", "", true);
    package.account(ALICE.into(), "files.example", "same", "", true);
    package.account(ALICE.into(), "files.example", "Same", "", true);
    for number in 0..200 {
        package.account(ALICE.into(), &format!("{number}.example"), "a", "", true);
    }
    package.account(0, "files.example", "same", "", false);
    let world = ground.world(Bt::Up).await;
    let accounts = Request {
        accounts: true,
        ..Request::default()
    };
    let done = world.import(accounts.clone()).await;
    // Alice has as many as there can be, which is said once
    let no_room = vec!["There can be at most 100 site accounts".to_owned()];
    assert_eq!((done.accounts_added, done.warnings), (101, no_room));
    let rows = world.store.read(|db| db.accounts(None)).await.unwrap();
    let row = rows
        .iter()
        .find(|row| row.username == "same" && row.owner == "alice");
    let row = row.unwrap();
    assert_eq!(
        (&*row.kind, &*row.host, row.enabled),
        ("site", "files.example", true)
    );
    assert_eq!((row.id.len(), &*row.info), (40, r#"{"imported":true}"#));
    assert!(rows.iter().any(|row| row.owner == "admin" && !row.enabled));
    assert_eq!(world.import(accounts).await.accounts_added, 0);
}

/// Up to 1.5.1 they were left out without a word.
#[tokio::test(flavor = "multi_thread")]
async fn an_owner_qts_says_nothing_about() {
    let Some(ground) = Ground::new() else { return };
    let package = Package::on(&ground.a);
    package.account(ALICE.into(), "files.example", "alice", "", true);
    package.account(0, "files.example", "admin", "", true);
    ground.nas.write("state/killed", "");
    let world = ground.world(Bt::Up).await;
    let accounts = Request {
        accounts: true,
        ..Request::default()
    };
    let done = world.import(accounts).await;
    // Administrators need no privilege
    let silent = vec!["QTS did not answer".to_owned()];
    assert_eq!((done.accounts_added, done.warnings), (1, silent));
}

#[tokio::test(flavor = "multi_thread")]
async fn official_folders_that_are_gone() {
    let Some(ground) = Ground::new() else { return };
    let package = Package::on(&ground.a);
    package.task(&Row {
        hash: hash(1),
        kind: 2,
        source: format!("{SITE}a"),
        temp: "../../etc",
        move_to: "Nowhere",
        ..Row::default()
    });
    let conf = "[global]\ndown_folder = Nowhere\nmove_folder = Nowhere\n";
    ground.nas.write("etc/config/ds.conf", conf);
    let world = ground.world(Bt::Up).await;
    let done = world.import(ALL).await;
    let warning = "Official download folder not found; keeping the current settings";
    assert_eq!(
        (done.settings, &*done.warnings),
        (true, &[warning.to_owned()][..])
    );
    let row = world.row(&url_id(format!("{SITE}a"))).await;
    let download = world.a.join("Download").display().to_string();
    assert_eq!((&row.temp_dir, &*row.move_dir), (&download, ""));
    assert_eq!(world.core.snapshot().settings.temp_dir, download);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_linked_temporary_folder_is_no_beginning() {
    let Some(ground) = Ground::new() else { return };
    let package = Package::on(&ground.a);
    package.task(&Row {
        hash: hash(1),
        kind: 2,
        source: format!("{SITE}a"),
        temp: "Download",
        ..Row::default()
    });
    // Made by somebody who may write to the share
    let temp = ground.a.join("Download/@DownloadStationTempFiles");
    folder(&temp, ALICE, 0o777);
    std::os::unix::fs::symlink(ground.a.join("homes/joe"), temp.join("joe")).unwrap();
    put(
        &ground
            .a
            .join("homes/joe")
            .join(format!("a.{}", hash(1)))
            .join("a"),
        "x",
    );
    let world = ground.world(Bt::Up).await;
    world.import(ALL).await;
    let row = world.row(&url_id(format!("{SITE}a"))).await;
    let own = world.a.join("@DownloadCenterTemp").join(&row.hash);
    assert_eq!(Path::new(&row.work_dir), own);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_to_import() {
    let Some(ground) = Ground::new() else { return };
    let world = ground.world(Bt::Up).await;
    assert!(!world.importer.is_offered());
    let found = world.detect().await;
    assert_eq!(
        serde_json::to_string(&found).unwrap(),
        r#"{"available":false,"official":{"enabled":false,"installed":false,"running":false},"settings":{"found":false},"volumes":[],"users_missing":[],"warnings":null,"migrated":false}"#
    );
    let done = world.import(ALL).await;
    assert!(!done.settings);
    let begin = "Settings not imported: ";
    assert!(done.warnings.len() == 1 && done.warnings[0].starts_with(begin));
}

#[tokio::test(flavor = "multi_thread")]
async fn not_while_the_official_package_runs() {
    let Some(ground) = Ground::new() else { return };
    fill(&ground);
    ground.nas.setting("DownloadStation", "Enable", "TRUE");
    ground.nas.write("proc/77/cmdline", "/usr/sbin/dsd\0-d\0");
    let world = ground.world(Bt::Up).await;
    let runs = OfficialPackage {
        enabled: true,
        installed: true,
        running: true,
    };
    assert_eq!(world.detect().await.official, runs);
    assert_eq!(world.try_import(ALL).await, Err(Refused::OfficialRuns));
    assert_eq!(world.count().await, (0, 0));
    assert!(!world.detect().await.migrated);
}
