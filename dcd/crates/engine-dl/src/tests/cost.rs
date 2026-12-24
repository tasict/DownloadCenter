//! What a download costs, to be compared with another version on the same
//! machine at the same time. Not a test: both parts are run by hand, the server
//! in a process of its own.

use std::fs;
use std::time::{Duration, Instant};

use dcd_engine::{Command, State};

use super::world::{File, FileServer, Rig, Scratch, Setup, add, noise, run};

fn number(name: &str) -> Option<i64> {
    std::env::var(name).ok()?.parse().ok()
}

/// Serves `$SIZE` bytes and writes the address to `$SERVER`.
#[test]
#[ignore = "for measuring"]
fn server() {
    run(async {
        let size = usize::try_from(number("SIZE")?).unwrap();
        let server = FileServer::start(File {
            data: noise(size, 1),
            etag: "\"cost\"".into(),
            ranges: true,
            ..File::default()
        })
        .await;
        fs::write(std::env::var("SERVER").unwrap(), server.url("/f.bin")).unwrap();
        std::future::pending().await
    });
}

/// Seconds of CPU time of this process and of the ones it waited for.
fn cpu() -> (f64, f64) {
    let stat = fs::read_to_string("/proc/self/stat").unwrap();
    let fields: Vec<&str> = stat
        .rsplit(')')
        .next()
        .unwrap()
        .split_whitespace()
        .collect();
    // In hundredths; the third field of the file is the first one here
    let time = |i: usize| fields[i - 3].parse::<f64>().unwrap() / 100.0;
    (time(14) + time(15), time(16) + time(17))
}

/// Downloads what the server has `$TIMES` times into `$TMPDIR`.
#[test]
#[ignore = "for measuring"]
fn download() {
    run(async {
        let times = number("TIMES")?;
        let url = fs::read_to_string(std::env::var("SERVER").unwrap()).unwrap();
        let dir = Scratch::new();
        let rig = Rig::start(Setup::default()).await?;
        let begun = Instant::now();
        let mut bytes = 0;
        for _ in 0..times {
            let _ = rig
                .engine
                .command("cost", Command::Remove { comes_back: false })
                .await;
            let task = dcd_engine::Add {
                max_down: number("LIMIT").unwrap_or(0),
                ..add("cost", url.clone(), &dir)
            };
            rig.run(task).await;
            // As often as the core asks
            while rig.status("cost").state == State::Active {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert_eq!(rig.status("cost").state, State::Complete);
            bytes += rig.status("cost").total;
        }
        let wall = begun.elapsed().as_secs_f64();
        rig.engine.stop().await;
        let (own, dcdl) = cpu();
        let gib = bytes as f64 / f64::from(1 << 30);
        println!(
            "cost 2.0 {:.2} s/GiB, dc-dl {:.2} s/GiB, {:.0} MiB/s",
            own / gib,
            dcdl / gib,
            gib * 1024.0 / wall
        );
        Some(())
    });
}
