//! The files of a torrent: which are wanted, their list, and what somebody else
//! does to them.

use std::fs;
use std::os::unix::process::CommandExt;
use std::sync::Arc;
use std::time::Duration;

use dcd_engine::{Add, Command, Connection, File, Folder};
use tokio::time::Instant;

use super::super::real::{a_while, dcbt};
use super::super::swarm::{Seeder, block};
use super::super::world::{PIECE, Scratch, random, run_for, torrent_with, whole};
use super::{Bt, TEST, data, put, request};
use crate::program::USER;

async fn list(bt: &Bt, torrent: &str) -> Option<Vec<File>> {
    let all = bt.session.statuses(true).await.unwrap();
    all[torrent].files.clone()
}

/// Priorities come with the torrent, and a plain choice of files takes them
/// back. The list is there when something about it has changed.
#[test]
fn priorities() {
    let program = dcbt!();
    run_for(TEST, async {
        let (data, place) = (data(), Scratch::new());
        let info = [
            &b"d5:filesl"[..],
            b"d6:lengthi16000e4:pathl5:a.mkvee",
            b"d4:attr1:p6:lengthi384e4:pathl4:.pad3:384ee",
            b"d6:lengthi100e4:pathl5:b.mkvee",
            b"d6:lengthi10e4:pathl5:c.srtee",
            b"e4:name5:Movie12:piece lengthi16384e6:pieces40:",
            &[b'x'; 40],
            b"e",
        ];
        let torrent = whole(&info.concat());
        let hash = &torrent.1;
        let bt = Bt::new(&program, &data).await;
        let add = Add {
            priorities: [(0, 7), (2, 4), (3, 4)].into(),
            ..request(&torrent, &place.join("work"))
        };
        bt.add(add).await.unwrap();
        let are = async |expected: [i64; 4]| {
            let files = list(&bt, hash).await.unwrap();
            let paths: Vec<_> = files.iter().map(|file| &file.path[..]).collect();
            assert_eq!(
                paths,
                [
                    "Movie/a.mkv",
                    "Movie/.pad/384",
                    "Movie/b.mkv",
                    "Movie/c.srt"
                ]
            );
            assert!(files[1].pad);
            let found: Vec<_> = files.iter().map(|file| file.priority).collect();
            assert_eq!(found, expected);
            assert!(
                files
                    .iter()
                    .all(|file| file.selected == (file.priority > 0))
            );
            assert_eq!(list(&bt, hash).await, None);
        };
        are([7, 0, 4, 4]).await;
        let choose = async |select: &[i64], levels: &[(i64, i64)]| {
            let priorities = levels.iter().copied().collect();
            let select = select.to_vec();
            bt.ask(hash, Command::SetFiles { select, priorities }).await;
        };
        choose(&[0, 2, 3], &[(0, 1), (2, 1), (3, 1)]).await;
        are([4, 0, 4, 4]).await;
        choose(&[0, 2, 3], &[(0, 4), (2, 7), (3, 1)]).await;
        are([4, 0, 7, 1]).await;
        choose(&[0, 2], &[(0, 1), (2, 1)]).await;
        are([4, 0, 4, 0]).await;
        assert_eq!(bt.status(hash).await.total, 16110);
        let none = Command::SetFiles {
            select: vec![1],
            priorities: [].into(),
        };
        assert!(bt.session.command(hash, none).await.is_err());
        assert_eq!(bt.status(hash).await.total, 16110);
        bt.stop().await;
    });
}

/// The list comes in parts, and meanwhile everything else goes on.
#[test]
fn a_hundred_thousand() {
    let program = dcbt!();
    run_for(TEST, async {
        const FILES: usize = 100_000;
        let (data, place) = (data(), Scratch::new());
        let files: String = (0..FILES)
            .map(|i| format!("d6:lengthi100e4:pathl4:d{:03}6:{i:06}ee", i / 1000))
            .collect();
        let sums = random((FILES * 100).div_ceil(PIECE) * 20);
        let info = format!(
            "d5:filesl{files}e4:name4:Many12:piece lengthi{PIECE}e6:pieces{}:",
            sums.len()
        );
        let torrent = whole(&[info.as_bytes(), &sums, b"e"].concat());
        let hash = &torrent.1;
        let bt = Bt::new(&program, &data).await;
        let mut add = request(&torrent, &place.join("work"));
        add.select = Some((0..FILES as i64 / 2).collect());
        let begun = Instant::now();
        bt.add(add.clone()).await.unwrap();
        let added = begun.elapsed();
        let (files, status) = tokio::join!(list(&bt, hash), async {
            let begun = Instant::now();
            let status = bt.session.status(hash).await.unwrap();
            (status, begun.elapsed())
        });
        let (files, all) = (files.unwrap(), begun.elapsed());
        eprintln!("added after {added:?}, status {:?}, list {all:?}", status.1);
        // The piece in the middle has a part of files that are not wanted
        let wanted = (FILES * 50).next_multiple_of(PIECE) as i64;
        assert_eq!((files.len(), status.0.total), (FILES, wanted));
        let last = &files[FILES - 1];
        assert_eq!((&last.path[..], last.selected), ("Many/d099/099999", false));
        assert!(files[0].selected);
        // The names are looked at before when there are files of the user
        assert_eq!(bt.remove(hash, false).await, Ok(true));
        add.folder.as_mut().unwrap().has_theirs = true;
        let begun = Instant::now();
        bt.add(add).await.unwrap();
        eprintln!("added after {:?} with its names compared", begun.elapsed());
        bt.stop().await;
    });
}

/// A file the user cuts short, which is also the one dc-bt seeds, does not end
/// it.
#[test]
fn a_file_cut_short() {
    let program = dcbt!();
    run_for(TEST, async {
        let (data, place) = (data(), Scratch::new());
        let content = random(4 * PIECE);
        let torrent = torrent_with("Cut", &[("a", &content)], "", PIECE);
        let mut add = request(&torrent, &place.join("work"));
        let file = place.join("work/Cut/a");
        put(&file, &content);
        fs::hard_link(&file, place.join("theirs")).unwrap();
        add.folder.as_mut().unwrap().has_theirs = true;
        add.check = true;
        let bt = Bt::new(&program, &data).await;
        let pid = Bt::pid(&data);
        let hash = bt.run(add).await;
        bt.written(&hash).await;
        assert!(block(&hash, 3).await == content[3 * PIECE..]);
        let theirs = fs::File::options().write(true).open(place.join("theirs"));
        theirs.unwrap().set_len(0).unwrap();
        let asking = super::super::swarm::ask_any(&hash, 3);
        assert!(
            tokio::time::timeout(Duration::from_secs(3), asking)
                .await
                .is_err()
        );
        a_while().await;
        let status = bt.status(&hash).await;
        assert_eq!(Bt::pid(&data), pid);
        eprintln!("{:?}: {}", status.state, status.error_message);
        bt.stop().await;
    });
}

/// Whoever hears that a torrent is removed may delete its files: dc-bt has none
/// of them open any more, and does not make one again.
#[test]
fn closed_when_it_is_removed() {
    let program = dcbt!();
    run_for(TEST, async {
        let (data, place) = (data(), Scratch::new());
        let bt = Bt::new(&program, &data).await;
        let pid = Bt::pid(&data);
        for round in 0..6 {
            let content = random(PIECE * 40);
            let seeder = Seeder::new(content.clone()).await;
            let name = format!("C{round}");
            let torrent = torrent_with(&name, &[("a", &content)], &seeder.url(), PIECE);
            let dir = place.join(&name);
            let hash = bt.run(request(&torrent, &dir)).await;
            if round % 2 == 0 {
                bt.written(&hash).await;
            } else {
                bt.until(&hash, "it begins", |status| status.completed > 0)
                    .await;
            }
            let comes_back = round % 3 == 0;
            assert_eq!(bt.remove(&hash, comes_back).await, Ok(true));
            let folder = dir.to_str().unwrap();
            // Only its own account may look at what a program has open
            let look = format!("ls -l /proc/{pid}/fd && cat /proc/{pid}/maps");
            let mut look = std::process::Command::new("sh")
                .args(["-c", &look])
                .uid(USER)
                .gid(USER)
                .output();
            let look = look.as_mut().unwrap();
            assert!(look.status.success(), "{look:?}");
            let open = String::from_utf8_lossy(&look.stdout);
            assert!(open.contains("dc-bt") && !open.contains(folder), "{open}");
            fs::remove_dir_all(&dir).unwrap();
            a_while().await;
            assert!(!dir.exists());
        }
        bt.stop().await;
    });
}

/// The folder is known by its descriptor only: with another name, and something
/// else in its place, the data goes where it went.
#[test]
fn a_folder_with_another_name() {
    let program = dcbt!();
    run_for(TEST, async {
        let (data, place) = (data(), Scratch::new());
        let content = random(PIECE * 8);
        let seeder = Seeder::new(content.clone()).await;
        let torrent = torrent_with("one", &[("a", &content)], &seeder.url(), PIECE);
        let add = request(&torrent, &place.join("work"));
        let Some(Folder { opened, .. }) = &add.folder else {
            unreachable!()
        };
        let opened = Arc::downgrade(opened);
        let bt = Bt::new(&program, &data).await;
        fs::rename(place.join("work"), place.join("moved")).unwrap();
        fs::create_dir(place.join("work")).unwrap();
        let hash = bt.run(add).await;
        bt.written(&hash).await;
        assert!(fs::read(place.join("moved/one/a")).unwrap() == content);
        assert_eq!(fs::read_dir(place.join("work")).unwrap().count(), 0);
        // This side keeps it open as long as dc-bt works in it: a volume that is
        // in use is not to be unmounted
        assert!(opened.upgrade().is_some());
        bt.remove(&hash, false).await.unwrap();
        assert!(opened.upgrade().is_none());
        bt.stop().await;
    });
}
