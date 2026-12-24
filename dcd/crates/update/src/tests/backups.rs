use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::backups::Backups;

const DAY: i64 = 86_400;

fn folder(names: &[String]) -> (Folder, Backups) {
    let folder = Folder::new();
    fs::create_dir_all(folder.0.join("backups")).unwrap();
    for name in names {
        fs::write(folder.0.join("backups").join(name), "").unwrap();
    }
    let backups = Backups::new(&folder.0);
    (folder, backups)
}

fn left(folder: &Folder) -> Vec<String> {
    names(&folder.0.join("backups"))
}

/// Days since each of the backups that are left, newest first.
fn after(ages: &[i64]) -> Vec<i64> {
    let name = |days: &i64| format!("dc-1.0.0-s1-{}.db", NOW - days * DAY);
    let (folder, backups) = folder(&ages.iter().map(name).collect::<Vec<_>>());
    backups.prune(NOW, None);
    assert_eq!(backups.list().len(), left(&folder).len());
    let list = backups.list();
    list.iter().map(|backup| (NOW - backup.at) / DAY).collect()
}

/// What users have deleted does not stay in the backups for ever.
#[test]
fn how_long_backups_stay() {
    assert_eq!(after(&[]), Vec::<i64>::new());
    // The newest two whatever their age
    assert_eq!(after(&[400, 500]), [400, 500]);
    assert_eq!(after(&[400, 500, 600, 31]), [31, 400]);
    // The others for 30 days
    assert_eq!(after(&[1, 2, 29, 30, 31, 90]), [1, 2, 29, 30]);
    // No more than eight
    let many: Vec<i64> = (1..=12).collect();
    assert_eq!(after(&many), many[..8]);
    // A clock that went back deletes nothing
    assert_eq!(after(&[-900, -800, -700]), [-900, -800, -700]);
}

#[test]
fn what_going_back_put_aside() {
    let name = |days: i64| format!("dc-replaced-{}.db", NOW - days * DAY);
    let logs = [40, 60].map(|days| name(days) + "-wal");
    let all = [
        name(40),
        name(50),
        name(60),
        name(1),
        logs[0].clone(),
        logs[1].clone(),
    ];
    let (folder, backups) = folder(&all);
    backups.prune(NOW, None);
    let mut expected = vec![name(40), name(1), logs[0].clone()];
    expected.sort();
    assert_eq!(left(&folder), expected);
}

/// Only names this package gives: they get into the script.
#[test]
fn foreign_names() {
    let names = [
        "dc-$(touch x)-s1-1.db",
        "dc-1.0.0-s1-1.db.part",
        "dc-1.0.0-s1--1.db",
        "dc-1.0.0-s+1-1.db",
        "dc-1.0.0-1-1.db",
        "dc--s1-1.db",
        "dc-1.0.0-beta-s1-1.db",
        "dc-1.0.0-s1-99999999999999999999.db",
        "dc-1.0.0-s1-.db",
        "dc-1.0.0-s1-1.db\n",
        "dc-replaced-1.db",
        "unfinished.db",
        "notes.txt",
    ];
    let (folder, backups) = folder(&names.map(str::to_owned));
    fs::create_dir(folder.0.join("backups/dc-1.0.0-s1-2.db")).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", folder.0.join("backups/dc-1.0.0-s1-3.db")).unwrap();
    assert_eq!(backups.list(), []);
    backups.prune(NOW, None);
    assert_eq!(left(&folder).len(), names.len() + 2);
    fs::write(folder.0.join("backups/dc-1.0.0_beta.1-s2-7.db"), "").unwrap();
    let list = backups.list();
    assert_eq!((list.len(), list[0].schema, list[0].at), (1, 2, 7));
}

/// The one an update restores is still there after the backup that is made for
/// it, also when it is old.
#[tokio::test]
async fn the_backup_that_is_needed_stays() {
    let site = Site::of(&[("0.9.0", 1), ("1.0.0", 2)]);
    let here = site.installed("1.0.0", 2).await;
    let old = format!("dc-0.9.0-s1-{}.db", NOW - 100 * DAY);
    here.backup(&old).await;
    for days in [60, 1, 2] {
        here.backup(&format!("dc-1.0.0-s2-{}.db", NOW - days * DAY))
            .await;
    }
    let job = here.install("0.9.0", true).await;
    assert_eq!(job.phase, Phase::Install, "{job:?}");
    let days = [2, 1, 0].map(|days| format!("dc-1.0.0-s2-{}.db", NOW - days * DAY));
    let expected = [&[old][..], &days].concat();
    assert_eq!(names(&here.data.join("backups")), expected);
}

/// Old backups go once a day, not only with the next update.
#[tokio::test]
async fn backups_go_without_an_update() {
    let here = Installed::new("1.0.0", 1).open().await;
    let off = Preferences {
        auto_check: Some(false),
        ..Preferences::default()
    };
    here.updater().set(off).await.unwrap();
    let mut pruned = 0;
    let count = || names(&here.data.join("backups")).len();
    for days in [50, 40, 29] {
        here.backup(&format!("dc-1.0.0-s1-{}.db", NOW - days * DAY))
            .await;
    }
    here.updater().tick(&mut pruned).await;
    assert_eq!(count(), 2);
    here.backup(&format!("dc-1.0.0-s1-{}.db", NOW - 60 * DAY))
        .await;
    here.now.fetch_add(DAY - 1, Ordering::SeqCst);
    here.updater().tick(&mut pruned).await;
    assert_eq!(count(), 3);
    here.now.fetch_add(1, Ordering::SeqCst);
    here.updater().tick(&mut pruned).await;
    assert_eq!(count(), 2);
}

/// A copy that was cut off, as versions 1.x leave it under the name of a
/// backup when the disk is full, is not restored.
#[tokio::test]
async fn half_a_backup_is_none() {
    let site = Site::of(&[("0.9.0", 1), ("1.0.0", 2)]);
    let here = site.installed("1.0.0", 2).await;
    let half = here.backup("dc-0.9.0-s1-1700000009.db").await;
    let whole = fs::read(&half).unwrap();
    let seen = || here.updater().status().releases[1].backup_at;
    assert_eq!(seen(), Some(1_700_000_009));
    for content in [&whole[..whole.len() - 1], &whole[..50], b""] {
        fs::write(&half, content).unwrap();
        assert_eq!(seen(), None);
        let refused = here.updater().install("0.9.0", true);
        assert_eq!(refused, Err(Refused::NoBackup));
    }
    // An older one that is whole takes its place
    here.backup("dc-0.9.0-s1-1700000001.db").await;
    assert_eq!(seen(), Some(1_700_000_001));
}

/// What a dcd was copying when it ended does not look like a backup, and goes.
#[tokio::test]
async fn a_backup_that_was_cut_off() {
    let here = Installed::new("1.0.0", 1);
    let half = here.data.join("backups/unfinished.db");
    fs::create_dir_all(half.parent().unwrap()).unwrap();
    fs::write(&half, "SQLite").unwrap();
    let here = here.open().await;
    assert!(!half.exists());
    let backups = Backups::new(&here.data);
    backups
        .make(&here.store, "1.0.0-beta.1+x", 7, 5)
        .await
        .unwrap();
    assert_eq!(
        names(&here.data.join("backups")),
        ["dc-1.0.0_beta.1_x-s7-5.db"]
    );
    let path = here.data.join("backups/dc-1.0.0_beta.1_x-s7-5.db");
    let mode = |path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(path), 0o600);
    let other = here.data.join("other");
    let made = Backups::new(&other).make(&here.store, "1.0.0", 7, 5).await;
    made.unwrap();
    assert_eq!(mode(other.join("backups")), 0o700);
}
