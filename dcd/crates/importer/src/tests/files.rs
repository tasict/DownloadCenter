//! What of the official files is read at all.

use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, chown, symlink};
use std::path::Path;

use super::world::{ALICE, Bt, Ground, JOE, Package, Row, folder, hash, put, torrent};
use crate::official::{Official, volumes};
use crate::temp::{TempFolders, begun_file};
use crate::{Detection, FoundVolume};

fn found(path: &Path, unfinished: usize) -> FoundVolume {
    FoundVolume {
        path: path.display().to_string(),
        tasks: unfinished,
        unfinished,
        completed: 0,
        accounts: 0,
    }
}

fn with_a_task(volume: &Path) -> Package {
    let package = Package::on(volume);
    package.task(&Row {
        hash: hash(1),
        kind: 2,
        source: "http://files.example/a".into(),
        ..Row::default()
    });
    package
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_top_of_a_volume_has_official_data() {
    let Some(ground) = Ground::new() else { return };
    with_a_task(&ground.a);
    // Anybody can put that into a share, which is below /share too
    with_a_task(&ground.a.join("Public"));
    symlink(ground.a.join("Public"), ground.nas.path("share/Public")).unwrap();
    symlink(&ground.a, ground.nas.path("share/again")).unwrap();
    let world = ground.world(Bt::Up).await;
    let Detection {
        volumes, warnings, ..
    } = world.detect().await;
    assert_eq!(volumes, [found(&world.a, 1)]);
    assert_eq!(warnings, None);
}

/// One warning for a volume whose data somebody else can have made.
#[tokio::test(flavor = "multi_thread")]
async fn official_data_is_only_roots() {
    let others = "other accounts can change it";
    for (what, why, change) in [
        ("a folder others can write to", others, |folder: &Path| {
            fs::set_permissions(folder, Permissions::from_mode(0o777)).unwrap();
        }),
        ("a file others can write to", others, |folder| {
            fs::set_permissions(folder.join("ds.db"), Permissions::from_mode(0o666)).unwrap();
        }),
        ("a log others can write to", others, |folder| {
            put(&folder.join("ds.db-wal"), "");
            fs::set_permissions(folder.join("ds.db-wal"), Permissions::from_mode(0o666)).unwrap();
        }),
        ("a file of somebody else", others, |folder| {
            chown(folder.join("ds.db"), Some(ALICE), None).unwrap();
        }),
        ("a folder of somebody else", others, |folder| {
            chown(folder, Some(ALICE), None).unwrap();
        }),
        (
            "a file with another name",
            "it has another name",
            |folder| {
                fs::hard_link(folder.join("ds.db"), folder.join("other")).unwrap();
            },
        ),
        ("a file that is too large", "file too large", |folder| {
            let file = fs::OpenOptions::new()
                .write(true)
                .open(folder.join("ds.db"));
            file.unwrap().set_len((256 << 20) + 1).unwrap();
        }),
        ("a link", "", |folder| {
            fs::rename(folder.join("ds.db"), folder.join("real")).unwrap();
            symlink("real", folder.join("ds.db")).unwrap();
        }),
        ("a linked folder", "", |folder| {
            let real = folder.with_file_name(".torrent2");
            fs::rename(folder, &real).unwrap();
            symlink(".torrent2", folder).unwrap();
        }),
    ] as [(&str, &str, fn(&Path)); 9]
    {
        let Some(ground) = Ground::new() else { return };
        let package = with_a_task(&ground.a);
        with_a_task(&ground.b);
        change(&package.folder);
        let world = ground.world(Bt::Up).await;
        let detection = world.detect().await;
        assert_eq!(detection.volumes, [found(&world.b, 1)], "{what}");
        let warnings = detection.warnings.unwrap_or_default();
        let [warning] = &warnings[..] else {
            panic!("{what}: {warnings:?}");
        };
        let begin = "Cannot read the official database on volume 1: ";
        let said = warning.strip_prefix(begin).expect(warning);
        assert!(!said.is_empty() && said.contains(why), "{what}: {said}");
    }
}

/// Neither beside the database nor in the daemon's folder.
#[tokio::test(flavor = "multi_thread")]
async fn reading_leaves_nothing_behind() {
    let Some(ground) = Ground::new() else { return };
    let package = Package::on(&ground.a);
    package
        .db
        .pragma_update(None, "journal_mode", "wal")
        .unwrap();
    // Only in the log, as long as the package has the database open
    package.task(&Row {
        hash: hash(1),
        ..Row::default()
    });
    let list = |folder: &Path| -> Vec<_> {
        let entries = fs::read_dir(folder).unwrap().map(Result::unwrap);
        let about = |entry: fs::DirEntry| {
            let about = entry.metadata().unwrap();
            (entry.file_name(), about.len(), about.modified().unwrap())
        };
        let mut list: Vec<_> = entries.map(about).collect();
        list.sort();
        list
    };
    let before = list(&package.folder);
    let world = ground.world(Bt::Up).await;
    assert_eq!(world.detect().await.volumes, [found(&world.a, 1)]);
    assert_eq!(list(&package.folder), before);
    assert!(!world.nas.path("data/import").exists());
}

/// A `.torrent` file counts when it is the torrent the task names.
#[test]
fn a_torrent_is_known_by_its_infohash() {
    let Some(ground) = Ground::new() else { return };
    let package = Package::on(&ground.a);
    let own = torrent("own", &["a"]);
    package.torrent(&own);
    let id = own.info_hash();
    let resume_file = package.folder.join(format!("{id}.fastresume"));
    put(&resume_file, "d");
    put(
        &package.folder.join(format!("{}.torrent", hash(2))),
        own.data(),
    );

    let official = Official::open(&ground.a).unwrap();
    assert_eq!(official.torrent(id).unwrap().data(), own.data());
    assert!(official.torrent(&hash(2)).is_none(), "another torrent");
    assert!(official.torrent(&hash(3)).is_none());
    let of = |hash: &str| official.resume_file(hash);
    assert_eq!(of(id).as_deref(), resume_file.to_str());
    assert_eq!(of(&hash(2)), None);
    chown(&resume_file, Some(ALICE), None).unwrap();
    assert_eq!(of(id), None);
}

#[test]
fn a_temporary_folder_is_roots_or_the_owners() {
    let Some(ground) = Ground::new() else { return };
    let share = ground.a.join("Download");
    let temp = share.join("@DownloadStationTempFiles");
    let of = |hash: &str, owner| {
        let wanted = (1..=9).map(super::world::hash).collect();
        TempFolders::new(wanted).of(&share, hash, owner)
    };
    assert_eq!(of(&hash(1), Some(ALICE)), None, "there is nothing at all");

    let at = |account: &str, number| temp.join(account).join(format!("a.b.{}", hash(number)));
    folder(&at("alice", 1), 0, 0o755);
    folder(&at("alice", 2), ALICE, 0o755);
    folder(&at("alice", 3), JOE, 0o755);
    // Somebody else's with the same id does not count
    folder(&at("alice", 4), 0, 0o755);
    folder(&at("joe", 4), JOE, 0o755);
    // Nobody can say which it is
    folder(&at("alice", 5), 0, 0o755);
    folder(&at("admin", 5), 0, 0o755);
    symlink(at("alice", 1), at("alice", 6)).unwrap();
    symlink(temp.join("alice"), temp.join("bob")).unwrap();
    put(&at("alice", 7), "a file");
    folder(&at("alice", 10), 0, 0o755);

    assert_eq!(of(&hash(1), Some(ALICE)), Some(at("alice", 1)));
    assert_eq!(of(&hash(2), Some(ALICE)), Some(at("alice", 2)));
    assert_eq!(of(&hash(2), None), None);
    assert_eq!(of(&hash(4), Some(ALICE)), Some(at("alice", 4)));
    for number in [3, 5, 6, 7, 8, 10] {
        assert_eq!(of(&hash(number), Some(ALICE)), None, "{number}");
    }
    assert_eq!(of("", Some(ALICE)), None);
    assert_eq!(of("*", Some(ALICE)), None);
}

#[test]
fn a_download_goes_on_in_a_file_of_its_own() {
    let Some(ground) = Ground::new() else { return };
    let folder = ground.a.join("Download/x");
    let own = |name: &str| put(&folder.join(name), "data");
    assert_eq!(begun_file(&folder, Some(ALICE)), None);
    own(".hidden");
    own("e");
    own("f");
    fs::create_dir(folder.join("a")).unwrap();
    symlink("e", folder.join("b")).unwrap();
    own("c");
    fs::hard_link(folder.join("c"), ground.a.join("Download/elsewhere")).unwrap();
    own("d");
    chown(folder.join("d"), Some(JOE), None).unwrap();
    assert_eq!(begun_file(&folder, Some(ALICE)).as_deref(), Some("e"));
    chown(folder.join("e"), Some(ALICE), None).unwrap();
    assert_eq!(begun_file(&folder, Some(ALICE)).as_deref(), Some("e"));
    assert_eq!(begun_file(&folder, None).as_deref(), Some("f"));
}

#[test]
fn no_volumes_where_nothing_is_shared() {
    assert!(volumes(Path::new("/nowhere"), |_| true).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_no_database_is_a_warning() {
    let Some(ground) = Ground::new() else { return };
    let package = with_a_task(&ground.a);
    fs::write(
        package.folder.join("ds.db"),
        "no database at all, but long enough",
    )
    .unwrap();
    let world = ground.world(Bt::Up).await;
    let detection = world.detect().await;
    assert!(detection.volumes.is_empty());
    assert_eq!(detection.warnings.unwrap().len(), 1);
}
