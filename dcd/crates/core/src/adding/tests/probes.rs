//! Looking up magnet links. The clock goes on by itself when nothing else does.

use std::sync::Arc;
use std::time::Duration;

use dcd_torrent::Magnet;
use tokio::time::{Instant, sleep};

use super::super::probes::Probes;
use super::world::{Seeker, folder, hash_of, torrent};
use crate::error::Error;

struct Rig {
    probes: Probes,
    seeker: Arc<Seeker>,
    dir: std::path::PathBuf,
}

impl Rig {
    fn new() -> Rig {
        let dir = folder("probes");
        std::fs::write(dir.join("left"), "from before").unwrap();
        let seeker = Arc::new(Seeker::default());
        let probes = Probes::new(seeker.clone(), dir.clone());
        assert!(!dir.exists(), "what was left is gone");
        Rig {
            probes,
            seeker,
            dir,
        }
    }

    /// What is in the folder.
    fn kept(&self) -> usize {
        std::fs::read_dir(&self.dir).map_or(0, |entries| entries.count())
    }

    fn know(&self, content: &[u8]) {
        let mut state = self.seeker.state();
        state.known.insert(hash_of(content), content.to_vec());
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn film(number: i64) -> Vec<u8> {
    torrent("Film", &[("Film", number)], "https://one.example/", false)
}

fn magnet_of(content: &[u8]) -> Magnet {
    magnet(&hash_of(content))
}

fn magnet(hash: &str) -> Magnet {
    Magnet::parse(format!("magnet:?xt=urn:btih:{hash}&tr=http://t.example/a")).unwrap()
}

fn other() -> Error {
    Error::Other("Cannot get the file list of this magnet link".to_owned())
}

#[tokio::test(start_paused = true)]
async fn files_are_found() {
    let rig = Rig::new();
    let content = film(1);
    let link = magnet_of(&content);
    rig.probes.look(&link, "bob", true).unwrap();
    sleep(Duration::from_secs(30)).await;
    assert!(rig.probes.torrent(&link).await.is_none());
    assert_eq!(rig.seeker.state().asked, [(link.link(), true)]);
    // Asking again starts nothing
    rig.probes.look(&link, "eve", false).unwrap();
    rig.know(&content);
    sleep(Duration::from_secs(3)).await;
    let found = rig.probes.torrent(&link).await.unwrap();
    assert_eq!(found.data(), content);
    assert_eq!(rig.seeker.state().asked.len(), 1);
    // It is kept for the add that follows, but not for ever
    sleep(Duration::from_secs(29 * 60)).await;
    assert!(rig.probes.torrent(&link).await.is_some());
    sleep(Duration::from_secs(2 * 60)).await;
    assert!(rig.probes.torrent(&link).await.is_none());
    sleep(Duration::from_secs(1)).await;
    assert_eq!(rig.kept(), 0);
}

#[tokio::test(start_paused = true)]
async fn it_does_not_take_for_ever() {
    let rig = Rig::new();
    let link = magnet_of(&film(1));
    rig.probes.look(&link, "bob", true).unwrap();
    sleep(Duration::from_secs(10 * 60 + 5)).await;
    let error = rig.probes.look(&link, "bob", true).unwrap_err();
    assert_eq!(
        error,
        Error::Other("Timed out getting the file list".to_owned())
    );
    assert_eq!(rig.seeker.state().ended, [link.info_hash()]);
    // Whoever asks after that begins again
    rig.probes.look(&link, "bob", true).unwrap();
    sleep(Duration::from_secs(1)).await;
    assert_eq!(rig.seeker.state().asked.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn an_error_of_the_engine() {
    let rig = Rig::new();
    let link = magnet_of(&film(1));
    rig.seeker.state().fails = true;
    rig.probes.look(&link, "bob", true).unwrap();
    sleep(Duration::from_secs(3)).await;
    assert_eq!(rig.probes.look(&link, "bob", true), Err(other()));
    // Nobody asked for the next one, and it is forgotten
    rig.probes.look(&link, "bob", true).unwrap();
    sleep(Duration::from_secs(90)).await;
    assert_eq!(rig.probes.look(&link, "bob", true), Ok(()));
}

/// A link must not make somebody add another torrent than the one it names.
#[tokio::test(start_paused = true)]
async fn another_torrent_than_asked_for() {
    let rig = Rig::new();
    let link = magnet_of(&film(1));
    let hash = link.info_hash().to_owned();
    rig.seeker.state().known.insert(hash, film(2));
    rig.probes.look(&link, "bob", true).unwrap();
    sleep(Duration::from_secs(3)).await;
    assert_eq!(rig.probes.look(&link, "bob", true), Err(other()));
}

#[tokio::test(start_paused = true)]
async fn the_engine_is_away() {
    let rig = Rig::new();
    let content = film(1);
    let link = magnet_of(&content);
    rig.seeker.state().away = true;
    rig.probes.look(&link, "bob", true).unwrap();
    sleep(Duration::from_secs(20)).await;
    assert!(rig.seeker.state().asked.is_empty());
    rig.seeker.state().away = false;
    sleep(Duration::from_secs(5)).await;
    assert_eq!(rig.seeker.state().asked.len(), 1);
    // It was started again, and knows nothing of it
    rig.seeker.state().probes.clear();
    sleep(Duration::from_secs(5)).await;
    assert_eq!(rig.seeker.state().asked.len(), 2);
    rig.know(&content);
    sleep(Duration::from_secs(3)).await;
    assert!(rig.probes.torrent(&link).await.is_some());
}

#[tokio::test(start_paused = true)]
async fn three_for_each_account() {
    let rig = Rig::new();
    let links: Vec<_> = (1..=5).map(|n| magnet_of(&film(n))).collect();
    for link in &links[..3] {
        rig.probes.look(link, "bob", true).unwrap();
    }
    assert_eq!(
        rig.probes.look(&links[3], "bob", true),
        Err(Error::TooManyProbes)
    );
    rig.probes.look(&links[0], "bob", true).unwrap();
    rig.probes.look(&links[3], "eve", true).unwrap();
    // Found ones do not count
    rig.know(&film(1));
    sleep(Duration::from_secs(3)).await;
    rig.probes.look(&links[4], "bob", true).unwrap();
}

#[tokio::test(start_paused = true)]
async fn it_is_ended() {
    let rig = Rig::new();
    let link = magnet_of(&film(1));
    rig.probes.look(&link, "bob", true).unwrap();
    sleep(Duration::from_secs(2)).await;
    rig.probes.end_if(link.info_hash(), |owner| owner == "eve");
    assert!(rig.seeker.state().ended.is_empty(), "it is bob's");
    rig.probes.end(link.info_hash());
    assert_eq!(rig.seeker.state().ended, [link.info_hash()]);
    // The next one has nothing to do with it
    rig.probes.look(&link, "eve", true).unwrap();
    rig.know(&film(1));
    sleep(Duration::from_secs(3)).await;
    assert!(rig.probes.torrent(&link).await.is_some());
    assert_eq!(rig.kept(), 1);
}

#[tokio::test(start_paused = true)]
async fn not_too_much_is_kept() {
    let rig = Rig::new();
    let began = Instant::now();
    for number in 1..=60 {
        let content = film(number);
        rig.know(&content);
        rig.probes.look(&magnet_of(&content), "bob", true).unwrap();
        sleep(Duration::from_secs(2)).await;
    }
    assert!(began.elapsed() < Duration::from_secs(30 * 60));
    assert_eq!(rig.kept(), 50);
    assert!(rig.probes.torrent(&magnet_of(&film(10))).await.is_none());
    assert!(rig.probes.torrent(&magnet_of(&film(11))).await.is_some());
}

/// A torrent may have 16 MiB: fewer of those are kept.
#[tokio::test(start_paused = true)]
async fn not_too_many_bytes_are_kept() {
    let rig = Rig::new();
    let large = |number: i64| {
        let mut content = film(number);
        // Beside what the hash is made of
        assert_eq!(content.pop(), Some(b'e'));
        content.extend_from_slice(b"2:zz15728640:");
        content.resize(content.len() + (15 << 20), b'x');
        content.push(b'e');
        content
    };
    for number in 1..=6 {
        let content = large(number);
        rig.know(&content);
        rig.probes.look(&magnet_of(&content), "bob", true).unwrap();
        sleep(Duration::from_secs(2)).await;
    }
    // Four times 15 MiB are less than 64
    assert_eq!(rig.kept(), 4);
    assert!(rig.probes.torrent(&magnet_of(&film(2))).await.is_none());
    assert!(rig.probes.torrent(&magnet_of(&film(3))).await.is_some());
}
