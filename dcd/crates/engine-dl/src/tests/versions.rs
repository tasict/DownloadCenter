//! Downloads that one version began and another one finishes: what 0.9 to 1.5
//! left on real data sets, and halves handed over between this engine and the
//! one of 1.x, in both directions. That one is run by a small program around it,
//! which is not part of this repository: `$ENGINE_1X`, with a dc-dl 1.x,
//! `$DC_DL_1X`. Without them those tests do nothing.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use dcd_engine::Add;
use serde_json::Value;

use super::pki::{Node, VALID};
use super::world::{File, FileServer, Rig, Scratch, Setup, add, check, dcdl, noise, run};
use crate::control::SHORT;

/// What the servers of the data sets had under a name.
fn text(name: &str, size: usize) -> Vec<u8> {
    let mut out = vec![b'.'; size];
    for at in (0..size).step_by(4096) {
        let line = format!("{name} {at}\n");
        let end = (at + line.len()).min(size);
        out[at..end].copy_from_slice(&line.as_bytes()[..end - at]);
    }
    out
}

fn control_files(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_symlink() {
            continue;
        }
        if path.is_dir() {
            control_files(&path, found);
        } else if crate::is_control_file(path.file_name().unwrap().to_str().unwrap()) {
            found.push(path);
        }
    }
}

#[test]
fn downloads_of_every_version() {
    run(async {
        dcdl()?;
        let sets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/data");
        for (version, count) in [("0.9.1", 8), ("1.3.0", 7), ("1.4.5", 7), ("1.5.1", 7)] {
            let place = Scratch::new();
            let done = Command::new("tar")
                .arg("-xzf")
                .arg(sets.join(format!("data-{version}.tar.gz")))
                .arg("-C")
                .arg(&*place)
                .status();
            assert!(done.unwrap().success());
            let mut found = Vec::new();
            control_files(&place, &mut found);
            assert_eq!(found.len(), count, "{version}");
            let rig = Rig::start(Setup::default()).await?;
            for control in found {
                let folder = control.parent().unwrap();
                // aria2's does not say more than numbers
                let record: Option<Value> =
                    serde_json::from_slice(&fs::read(&control).unwrap()).ok();
                let of = |key: &str| Some(record.as_ref()?[key].as_str()?.to_owned());
                let id = of("ref").unwrap_or_else(|| "aria2".into());
                let name = of("name").unwrap_or_else(|| "url-aria2.bin".into());
                let data = Arc::new(text(&name, 2_600_000));
                let server = FileServer::start(File {
                    data: data.clone(),
                    etag: of("etag").unwrap_or_default(),
                    ranges: true,
                    ..File::default()
                })
                .await;
                rig.add(Add {
                    dir: folder.to_str().unwrap().into(),
                    ..add(&id, server.url("/elsewhere"), &place)
                })
                .await;
                let status = rig.status(&id);
                assert_eq!((&*status.name, status.total), (&*name, 2_600_000));
                assert!(
                    status.completed >= 1 << 20,
                    "{version} {name}: {}",
                    status.completed
                );
                rig.resume(&id).await;
                rig.complete(&id).await;
                check(folder.join(&name), &data);
                assert!(!control.exists());
                // Exactly what was missing is fetched, holes included
                let asked = server.seen();
                let parts = asked.iter().map(|a| a.range().unwrap());
                let fetched: usize = parts.map(|(from, to)| to.unwrap() + 1 - from).sum();
                assert_eq!(fetched as i64, status.total - status.completed, "{asked:?}");
                rig.engine
                    .command(&id, dcd_engine::Command::Remove { comes_back: false })
                    .await
                    .unwrap();
            }
            let aria2 = usize::from(version == "0.9.1");
            assert_eq!(rig.logs().len(), aria2, "{:?}", rig.logs());
        }
        Some(())
    });
}

struct Former {
    engine: PathBuf,
    dcdl: PathBuf,
}

impl Former {
    fn find() -> Option<Former> {
        let path = |name| {
            let path = std::env::var_os(name).map(PathBuf::from);
            if path.is_none() {
                eprintln!("skipped: {name} is not set");
            }
            path
        };
        Some(Former {
            engine: path("ENGINE_1X")?,
            dcdl: path("DC_DL_1X")?,
        })
    }

    /// Runs the engine of 1.x until that many bytes are there, 0 for all.
    /// Returns its last status and what it logged.
    async fn run(
        &self,
        id: &str,
        url: String,
        dir: &Scratch,
        out: &str,
        stop: u64,
    ) -> (Value, String) {
        let home = Scratch::new();
        let mut command = tokio::process::Command::new(&self.engine);
        command.arg("-dc-dl").arg(&self.dcdl);
        command.arg("-data").arg(&*home).arg("-dir").arg(&**dir);
        command.args(["-ref", id, "-url", &url, "-out", out]);
        command.args(["-stop", &stop.to_string()]);
        let done = command.output().await.unwrap();
        let log = String::from_utf8(done.stderr).unwrap();
        // Without what it says about itself
        let lines = log.lines().filter(|l| !l.contains(" url engine: "));
        let log = lines.collect::<Vec<_>>().join("\n");
        (serde_json::from_slice(&done.stdout).unwrap(), log)
    }
}

/// How many pieces the record claims, and that they are in the data.
fn claimed(dir: &Path, name: &str, data: &[u8]) -> usize {
    let record = fs::read_to_string(dir.join(format!(".{name}.dcdl"))).unwrap();
    super::control::claims(&record, &fs::read(dir.join(name)).unwrap(), data)
}

/// Which pieces the record says are complete.
fn recorded(dir: &Path) -> Vec<bool> {
    let record = fs::read(dir.join(".f.bin.dcdl")).unwrap();
    let record: Value = serde_json::from_slice(&record).unwrap();
    let digits = record["bits"].as_str().unwrap().chars();
    let digits = digits.map(|c| c.to_digit(16).unwrap());
    digits
        .flat_map(|d| (0..4).map(move |i| d & (8 >> i) != 0))
        .collect()
}

/// Both engines take turns with one file, with several connections and
/// therefore holes. Whoever comes next begins nowhere in what is recorded.
#[test]
fn both_engines_take_turns() {
    run(async {
        dcdl()?;
        let former = Former::find()?;
        let data = noise((96 << 20) + 12_345, 60);
        let server = FileServer::start(File {
            data: data.clone(),
            etag: "\"turns\"".into(),
            ranges: true,
            delay: Duration::from_millis(8),
            ..File::default()
        })
        .await;
        let dir = Scratch::new();
        let mut there = 0;
        let mut before = Vec::<bool>::new();
        for turn in 0..7_usize {
            // At most four pieces are begun and not complete, so there are two
            // more. The last turn, of 1.x, goes on to the end
            let goal = if turn < 6 { (there + 6) << 20 } else { 0 };
            server.change(|f| f.held = turn < 6);
            server.forget();
            if turn % 2 == 0 {
                let url = server.url("/f.bin");
                let (status, log) = former.run("t", url, &dir, "", goal as u64).await;
                let state = if turn < 6 { "paused" } else { "complete" };
                assert_eq!((&status["state"], &*log), (&state.into(), ""), "{status}");
            } else {
                let rig = Rig::start(Setup::default()).await?;
                rig.add(add("t", server.url("/f.bin"), &dir)).await;
                assert_eq!(rig.status("t").completed as usize, there << 20);
                rig.resume("t").await;
                rig.reach("t", goal as i64).await;
                rig.engine.stop().await;
                assert!(rig.logs().is_empty());
            }
            if turn > 0 {
                for asked in server.seen() {
                    let (from, _) = asked.range().unwrap();
                    assert!(!before[from >> 20], "turn {turn}: {asked:?}");
                }
            }
            if turn < 6 {
                let now = claimed(&dir, "f.bin", &data);
                assert!(now > there, "turn {turn}: {there}, then {now}");
                (there, before) = (now, recorded(&dir));
            }
        }
        check(dir.join("f.bin"), &data);
        assert_eq!(dir.names(), ["f.bin"]);
        Some(())
    });
}

/// What cannot be reached is the same error for the user as it was with 1.x. That
/// one asks the system for the number of an interface in dc-dl, this one in dcd,
/// and it had the spelling of a host from libcurl.
///
/// Only one thing is wrong with each certificate: which of two is named depends on
/// the version of libcurl.
#[test]
fn the_same_errors_in_both_engines() {
    run(async {
        dcdl()?;
        let former = Former::find()?;
        let unknown = Node::authority("Unknown", None, "");
        let mut servers = Vec::new();
        let mut urls = [
            "http://[fe80::1%25nobody0]/f",
            "http://[fe80::1%25lo]:9/f",
            "http://127.0.0.1:9/f",
            "http://nobody.invalid/f",
        ]
        .map(str::to_owned)
        .to_vec();
        for (host, name) in [
            ("127.1", None),
            ("0x7f.1", None),
            ("LocalHost", Some("localhost")),
        ] {
            let node = Node::server(&unknown, "", name, VALID);
            let server = FileServer::https(node.alone(), File::default()).await;
            urls.push(format!("https://{host}:{}/f", server.at.port()));
            servers.push(server);
        }
        for url in &urls {
            let (before, _) = former.run("e", url.clone(), &Scratch::new(), "", 0).await;
            let rig = Rig::start(Setup::default()).await?;
            let dir = Scratch::new();
            rig.run(add("e", url, &dir)).await;
            let (code, text) = rig.error("e").await;
            println!("{url}: {before}, now {code} {text}");
            assert_eq!(before["state"], "error", "{url}");
            assert_eq!(timeless(&text), timeless(before["error"].as_str().unwrap()));
            assert_eq!(before["code"], code, "{url}");
        }
        Some(())
    });
}

/// Without the milliseconds that libcurl names.
fn timeless(text: &str) -> String {
    let words = text.split(' ').collect::<Vec<_>>();
    let kept = words.iter().enumerate().filter(|(i, word)| {
        let next = words.get(i + 1).is_some_and(|next| next.starts_with("ms"));
        !(next && word.parse::<u64>().is_ok())
    });
    kept.map(|(_, word)| *word).collect::<Vec<_>>().join(" ")
}

/// Long names: 1.x takes nothing over from here and begins again. What it left
/// itself is not taken over here, as nobody can tell what is missing in it.
#[test]
fn long_names_between_both_engines() {
    run(async {
        dcdl()?;
        let former = Former::find()?;
        let data = noise(24 << 20, 61);
        let server = FileServer::start(File {
            data: data.clone(),
            etag: "\"long\"".into(),
            ranges: true,
            delay: Duration::from_millis(5),
            held: true,
            ..File::default()
        })
        .await;
        let name = "n".repeat(250);
        let task = |dir: &Scratch| Add {
            out: name.clone(),
            ..add("l", server.url("/f"), dir)
        };

        let dir = Scratch::new();
        let rig = Rig::start(Setup::default()).await?;
        rig.run(task(&dir)).await;
        rig.reach("l", 8 << 20).await;
        rig.engine.stop().await;
        assert_eq!(dir.names(), [&*format!(".{SHORT}.dcdl"), SHORT]);
        server.change(|f| f.held = false);
        let (status, _) = former.run("l", server.url("/f"), &dir, &name, 0).await;
        assert_eq!(status["state"], "complete");
        check(dir.join(&name), &data);

        // Later it comes back here, after it was paused there
        let (status, _) = former.run("l", server.url("/f"), &dir, &name, 0).await;
        assert_eq!(status["state"], "complete");
        let dir = Scratch::new();
        server.change(|f| f.held = true);
        former
            .run("l", server.url("/f"), &dir, &name, 8 << 20)
            .await;
        server.change(|f| f.held = false);
        assert_eq!(dir.names(), [&*name]);
        assert_ne!(fs::read(dir.join(&name)).unwrap(), *data);
        let rig = Rig::start(Setup::default()).await?;
        rig.run(task(&dir)).await;
        rig.complete("l").await;
        check(dir.join(SHORT), &data);
        assert_eq!(dir.names(), [SHORT]);
        Some(())
    });
}
