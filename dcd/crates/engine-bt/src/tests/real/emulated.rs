//! The program for another processor, `$DC_BT`, under `$DC_BT_EMULATOR`:
//! `qemu-arm` for example.

use std::fs;

use serde_json::json;
use tokio::process::Command;

use super::super::swarm::{Seeder, ask_any};
use super::super::world::{PIECE, Scratch, random, run_for, torrent_with};
use super::{Bare, SOON, dcbt, folder, is_written, needs, settings, take};

/// It downloads, checks, seeds, and goes on with what it saved. The filter for
/// system calls is that of this processor, so it gets none.
#[test]
fn for_another_processor() {
    let program = dcbt!();
    let emulator = needs!("DC_BT_EMULATOR");
    let command = || {
        let mut command = Command::new(&emulator);
        command.arg(&program);
        command
    };
    run_for(SOON * 8, async {
        let data = Scratch::new();
        let content = random(PIECE * 40 + 77);
        let (a, b) = content.split_at(PIECE * 9 + 5);
        let files = [("a", a), ("b", b)];
        let seeder = Seeder::new(content.clone()).await;
        let new = torrent_with("new", &files, &seeder.url(), PIECE);
        let there = torrent_with("there", &files, "", PIECE);
        let (one, two) = (data.join("one"), data.join("two"));
        fs::create_dir_all(two.join("there")).unwrap();
        for (name, content) in files {
            fs::write(two.join("there").join(name), content).unwrap();
        }
        take(&two);
        let (one, two) = (folder(&one), folder(&two));
        for round in 0..2 {
            let resume = if round == 0 { "check" } else { "saved" };
            let mut bt = Bare::by(command(), &data, settings(27431)).await;
            for (id, torrent, stage) in [(1, &new, &one), (2, &there, &two)] {
                let added = bt.add(id, torrent, stage, json!({"resume": resume})).await;
                assert_eq!(added["resumed"], round > 0, "{added}");
                bt.run(id).await;
                let written = bt.until(id, "all is there", is_written).await;
                assert_eq!(written.entry["done"], content.len());
                let block = ask_any(&torrent.1, 20).await;
                assert!(block == content[PIECE * 20..PIECE * 21]);
            }
            for (name, content) in files {
                assert!(fs::read(data.join("one/new").join(name)).unwrap() == content);
            }
            eprintln!("{}", bt.log());
            bt.quit().await;
        }
    });
}
