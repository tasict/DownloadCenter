//! When the system has no thread left for dc-bt.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use dcd_engine::{Add, Command};
use tokio::time::timeout;

use super::super::real::dcbt;
use super::super::world::{PIECE, Scratch, random, run_for, torrent_with, within};
use super::guard::{own_name, with_seed};
use super::{Bt, data, log_of, request};

/// Every thread the container may still have, until this is dropped.
struct Taken(Arc<AtomicBool>);

impl Taken {
    /// Takes them, and what becomes free later.
    async fn all() -> Taken {
        let (over, full) = (AtomicBool::new(false), AtomicBool::new(false));
        let (over, full) = (Arc::new(over), Arc::new(full));
        let (until, reached) = (over.clone(), full.clone());
        thread::spawn(move || {
            let mut count = 0;
            while !until.load(Ordering::Relaxed) && count < 2000 {
                let until = until.clone();
                let wait = move || {
                    while !until.load(Ordering::Relaxed) {
                        thread::park_timeout(Duration::from_millis(50));
                    }
                };
                match thread::Builder::new().stack_size(65536).spawn(wait) {
                    Ok(_) => count += 1,
                    Err(_) => {
                        reached.store(true, Ordering::Relaxed);
                        thread::sleep(Duration::from_millis(1));
                    }
                }
            }
        });
        within(Duration::from_secs(10), "a limit of threads", async || {
            full.load(Ordering::Relaxed)
        })
        .await;
        Taken(over)
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Work for a thread that could not be started is done when one can be, though
/// nobody asks for more of it.
#[test]
#[ignore = "takes all threads: alone, in a container with --pids-limit 150"]
fn a_thread_that_cannot_be_started() {
    let program = dcbt!();
    run_for(Duration::from_secs(90), async {
        let name = own_name().await.expect("no name leads here");
        let (data, place) = (data(), Scratch::new());
        let bt = Bt::new(&program, &data).await;
        let named = torrent_with("Named", &[("f", &random(PIECE))], "", PIECE);
        let hash = named.1.clone();
        let add = Add {
            torrent: with_seed(named.0.clone(), &format!("http://{name}:9/")),
            ..request(&named, &place.join("named"))
        };
        bt.add(add).await.unwrap();

        let taken = Taken::all().await;
        bt.ask(&hash, Command::SetGuard(true)).await;
        let said = |what: &str| log_of(&data).matches(what).count();
        let first = async || said("cannot start a thread") > 0;
        within(Duration::from_secs(5), "it says so", first).await;
        let begun = tokio::time::Instant::now();
        while begun.elapsed() < Duration::from_secs(3) {
            // It answers all the while
            timeout(Duration::from_secs(1), bt.status(&hash))
                .await
                .unwrap();
        }
        assert_eq!(said("its name leads to the NAS"), 0);

        drop(taken);
        let gone = async || said("its name leads to the NAS") == 1;
        within(Duration::from_secs(5), "the lookup", gone).await;
        bt.stop().await;
    });
}
