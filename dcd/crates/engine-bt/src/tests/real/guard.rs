//! The guard as long as the addresses of the NAS cannot be read.

use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

use dcd_sidecar::Family;
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::time::sleep;

use super::super::engine::guard::{own_name, with_seed};
use super::super::engine::sources::own_address;
use super::super::swarm::{Server, Tracker};
use super::super::world::{PIECE, Scratch, random, run_for, torrent_with, within};
use super::{Bare, SOON, a_while, dcbt, folder, needs, settings};

/// An address that is nobody's, and so surely not one of the NAS.
const ELSEWHERE: &str = "http://192.0.2.1:9/announce";
const FAILED: &str = "cannot read the addresses of the NAS: ";
const REMOVED: &str = "web seed removed: its name leads to the NAS";

async fn trackers(bt: &mut Bare, id: i64) -> Vec<Value> {
    let from = json!({"id": id, "from": 0});
    let list = bt.ask("list_trackers", from, &[]).await;
    list["trackers"].as_array().unwrap().clone()
}

async fn urls(bt: &mut Bare, id: i64) -> Vec<String> {
    let all = trackers(bt, id).await.into_iter();
    all.map(|tracker| tracker["url"].as_str().unwrap().to_owned())
        .collect()
}

/// A dc-bt in which these of the attempts to read the addresses fail. Only the
/// first thread is watched: that opens no other sockets, and libtorrent, which
/// cannot go on without them, has threads of its own.
fn failing(strace: &OsStr, program: &Path, which: &str) -> Command {
    let mut command = Command::new(strace);
    command
        .args(["-D", "-qq", "-o", "/dev/null", "-e", "trace=socket", "-e"])
        .arg(format!("inject=socket:error=EACCES:when={which}"))
        .arg(program);
    command
}

/// Any address could be one of them then, so a torrent with the guard connects
/// to none. One without it goes on.
#[test]
fn any_address_can_be_that_of_the_nas() {
    let program = dcbt!();
    let strace = needs!("DC_STRACE");
    run_for(SOON * 3, async {
        let Some(name) = own_name().await else { return };
        let data = Scratch::new();
        let command = failing(&strace, &program, "1+");
        let mut bt = Bare::by(command, &data, settings(27431)).await;
        let tracker = Tracker::with_peers(&[]).await;
        let server = Server::new(|client| Box::pin(async move { drop(client) })).await;
        let named = tracker.url_at(&name);
        let mut hashes = Vec::new();
        for (id, guard) in [(1, true), (2, false)] {
            let torrent = torrent_with(&format!("t{id}"), &[("a", &random(9))], &named, PIECE);
            let seed = format!("http://{name}:{}/", server.port);
            let torrent = (with_seed(torrent.0, &seed), torrent.1);
            let stage = folder(&data.join(format!("{id}")));
            let more = json!({"guard": guard, "trackers": [ELSEWHERE]});
            bt.add(id, &torrent, &stage, more).await;
            bt.run(id).await;
            hashes.push(torrent.1);
        }
        within(SOON, "an announce", async || tracker.count(&hashes[1]) > 0).await;
        a_while().await;
        assert_eq!(tracker.count(&hashes[0]), 0);
        // A name is not refused before it is known where it leads
        assert_eq!(urls(&mut bt, 1).await, [&named[..]], "{}", bt.log());
        assert_eq!(urls(&mut bt, 2).await.len(), 2);
        let asked = &trackers(&mut bt, 1).await[0];
        eprintln!("{asked}");
        assert!(asked["fails"].as_i64() > Some(0), "{asked}");
        assert!(!bt.log().contains(REMOVED));
        assert_eq!(bt.log().matches(FAILED).count(), 1, "{}", bt.log());
        bt.quit().await;
    });
}

/// They are read again every minute. What was held back until then may be asked,
/// and those that were known stay when it fails later.
#[test]
fn the_addresses_come_later() {
    let program = dcbt!();
    let strace = needs!("DC_STRACE");
    run_for(Duration::from_secs(240), async {
        let Some(name) = own_name().await else { return };
        let own = format!("http://{}:9/announce", own_address().unwrap());
        let (torrent, hash) = torrent_with("one", &[("a", &random(9))], &own, PIECE);
        let torrent = (with_seed(torrent, &format!("http://{name}:9/")), hash);
        let (one, two) = (Scratch::new(), Scratch::new());
        let start = async |which: &str, port: u16, data: &Scratch| {
            let command = failing(&strace, &program, which);
            let mut bt = Bare::by(command, data, settings(port)).await;
            let stage = folder(&data.join("stage"));
            let more = json!({"guard": true, "trackers": [ELSEWHERE]});
            bt.add(1, &torrent, &stage, more).await;
            bt
        };
        let mut late = start("1", 27431, &one).await;
        let mut lost = start("2+", 27432, &two).await;
        assert_eq!(urls(&mut late, 1).await, [""; 0]);
        assert_eq!(late.log().matches(FAILED).count(), 1, "{}", late.log());
        assert!(!late.log().contains(REMOVED));
        assert_eq!(urls(&mut lost, 1).await, [ELSEWHERE]);
        assert!(!lost.log().contains(FAILED));

        let minute = Duration::from_secs(70);
        within(minute, "they are known", async || {
            urls(&mut late, 1).await == [ELSEWHERE]
        })
        .await;
        let is_looked_up = async || late.log().contains(REMOVED);
        within(SOON, "where its web seed leads", is_looked_up).await;
        // It fails twice at least
        sleep(minute).await;
        assert_eq!(late.log().matches(FAILED).count(), 1, "{}", late.log());
        assert_eq!(urls(&mut lost, 1).await, [ELSEWHERE]);
        assert_eq!(lost.log().matches(FAILED).count(), 1, "{}", lost.log());
        late.quit().await;
        lost.quit().await;
    });
}

/// Without any of these sockets libtorrent stops all torrents. A dc-bt that has
/// none ends, and says why.
#[test]
fn libtorrent_that_cannot_go_on() {
    let program = dcbt!();
    run_for(SOON, async {
        let data = Scratch::new();
        let mut without = Bare::usual(&program, &data);
        without.families.retain(|family| *family != Family::Netlink);
        let mut bt = Bare::start(without, &data).await;
        bt.say("settings", settings(27431), &[]).await;
        assert_eq!(bt.end().await.code(), Some(1));
        let log = bt.log();
        assert!(log.contains("libtorrent cannot go on: "), "{log}");
        assert_eq!(log.matches(FAILED).count(), 1, "{log}");
    });
}
