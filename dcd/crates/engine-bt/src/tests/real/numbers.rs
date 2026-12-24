//! dcd hears within seconds what others take, whoever they are and however long
//! they stay. libtorrent says nothing of a peer that comes or goes, and counts
//! once a second.

use std::time::Duration;

use serde_json::json;
use tokio::time::{Instant, sleep};

use super::super::engine::put;
use super::super::swarm::Taker;
use super::super::world::{PIECE, Scratch, random, run, torrent_with};
use super::{Bare, dcbt, folder, is_written};

/// Without a reason dc-bt only looks once a minute.
const WHILE: Duration = Duration::from_secs(10);

/// Somebody comes and says nothing for a while, and then takes these pieces and
/// leaves.
async fn take(program: &std::path::Path, pieces: usize) {
    let data = Scratch::new();
    let content = random(PIECE * 8);
    let torrent = torrent_with("one", &[("a", &content)], "", PIECE);
    let stage = folder(&data.join("stage"));
    put(&data.join("stage/one/a"), &content);
    let mut bt = Bare::new(program, &data, 27431).await;
    let check = json!({"resume": "check"});
    bt.add(1, &torrent, &stage, check).await;
    bt.run(1).await;
    bt.until(1, "it is complete", is_written).await;
    sleep(Duration::from_secs(3)).await;

    let mut taker = Some(Taker::of_any(&torrent.1).await);
    sleep(Duration::from_secs(8)).await;
    for piece in 0..pieces {
        let block = taker.as_mut().unwrap().take(piece).await.unwrap();
        assert!(block == content[piece * PIECE..][..PIECE]);
        if piece + 1 == pieces {
            taker = None;
        }
        let begun = Instant::now();
        let sent = (piece + 1) * PIECE;
        bt.until(1, "it is counted", |heard| heard.entry["uploaded"] == sent)
            .await;
        assert!(begun.elapsed() < WHILE, "{piece}: {:?}", begun.elapsed());
        sleep(Duration::from_secs(1)).await;
    }
    bt.quit().await;
}

#[test]
fn what_somebody_takes_who_stays() {
    let program = dcbt!();
    run(take(&program, 3));
}

#[test]
fn what_somebody_takes_who_leaves_at_once() {
    let program = dcbt!();
    run(take(&program, 1));
}
