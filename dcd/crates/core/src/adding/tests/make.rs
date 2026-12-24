//! What a new task looks like.

use std::sync::Arc;

use dcd_torrent::{Magnet, Torrent};

use super::super::make::{Made, Source, task};
use super::super::{AccountChoice, Choices, Folders, Found};
use super::world::{admin, found, program, torrent};
use crate::memory::MemoryProfile;
use crate::settings::Settings;
use crate::state::{Kind, State};
use crate::task::AutoRemove;

const ONE: &str = "https://one.example/announce";

fn folders() -> Folders {
    Folders {
        temp: "/share/Download".to_owned(),
        move_to: "/share/Media".to_owned(),
    }
}

fn make(source: Source<'_>, choices: &Choices) -> Made {
    let mut settings = Settings::new(MemoryProfile::Normal, "/share/Download");
    settings.auto_remove = "seeded".to_owned();
    task(
        "ab".repeat(20),
        source,
        folders(),
        choices,
        Arc::new(settings),
        77,
    )
}

fn url(url: &str, hoster: Option<Found>, choices: &Choices) -> Made {
    let source = Source::Url {
        url,
        kind: Kind::Http,
        proxy: "",
        hoster: hoster.map(|found| ("shelf".to_owned(), found)),
    };
    make(source, choices)
}

fn of_torrent(content: &[u8], choices: &Choices) -> Made {
    let source = Source::Torrent {
        torrent: &Torrent::parse(content).unwrap(),
        link: None,
        extra: Vec::new(),
        public: vec![ONE.to_owned(), "udp://public.example:80".to_owned()],
        engine: "libtorrent",
    };
    make(source, choices)
}

#[test]
fn of_a_url() {
    let made = url("https://files.example/a%20b.iso?x=1", None, &admin());
    let task = &made.task;
    assert_eq!(task.name, "a b.iso");
    assert_eq!(task.source, "https://files.example/a%20b.iso?x=1");
    assert_eq!((task.kind, &task.state), (Kind::Http, &State::Queued));
    assert_eq!(
        (&*task.temp_dir, &*task.move_dir),
        ("/share/Download", "/share/Media")
    );
    assert_eq!((&*task.owner, &*task.caller), ("admin", "Web"));
    assert_eq!(task.created_at, 77);
    assert_eq!(task.auto_remove, AutoRemove::Completed, "it never seeds");
    assert_eq!(task.options.account_mode, "auto");
    assert!(!task.options.guarded && !task.options.skip_cert_check);
    assert_eq!(made.log, ["Added"]);
    assert_eq!(made.login, None);
}

#[test]
fn of_a_url_with_choices() {
    let choices = Choices {
        name: "c.iso".to_owned(),
        headers: vec!["Cookie: a=b".to_owned()],
        account: AccountChoice {
            mode: "manual".to_owned(),
            user: "me".to_owned(),
            password: "secret".to_owned(),
            ..AccountChoice::default()
        },
        paused: true,
        auto_remove: "completed".to_owned(),
        skip_cert_check: true,
        ..program()
    };
    let made = url("https://files.example/a.iso", None, &choices);
    let task = &made.task;
    assert_eq!((&*task.name, &*task.options.out), ("c.iso", "c.iso"));
    assert_eq!(task.options.headers, ["Cookie: a=b"]);
    assert_eq!(task.options.account_mode, "manual");
    assert_eq!(made.login.as_deref(), Some("me\0secret"));

    assert!(task.user_paused && task.options.guarded && task.options.skip_cert_check);
    assert_eq!(task.auto_remove, AutoRemove::Completed);
}

#[test]
fn of_a_hoster() {
    let link = "https://shelf.example/f/1";
    let mut at = found("https://cdn.shelf.example/x", "../film.mkv", 1234);
    at.at.headers = vec!["Cookie: s=1".to_owned()];
    at.at.expires_at = 99;
    at.at.no_pages = true;
    let task = url(link, Some(at.clone()), &admin()).task;
    assert_eq!(task.source, link);
    assert_eq!(task.name, ".._film.mkv", "a name, not a path");
    assert_eq!(task.size, 1234);
    let options = &task.options;
    assert_eq!(
        (&*options.hoster, &*options.hoster_account),
        ("shelf", "a1")
    );
    assert_eq!(
        (&*options.orig_url, &*options.direct),
        (link, "https://cdn.shelf.example/x")
    );
    assert_eq!(options.direct_headers, ["Cookie: s=1"]);
    assert_eq!((options.expires_at, options.no_pages), (99, true));
    assert_eq!(options.out, ".._film.mkv");

    let named = Choices {
        name: "mine.mkv".to_owned(),
        ..admin()
    };
    at.size = -5;
    let task = url(link, Some(at), &named).task;
    assert_eq!(task.options.out, "mine.mkv");
    assert_eq!(task.size, 0, "a size that is none");
}

#[test]
fn of_a_magnet() {
    let hash = "ab".repeat(20);
    let link = format!("magnet:?xt=urn:btih:{hash}&dn=Film&tr={ONE}");
    let magnet = Magnet::parse(&link).unwrap();
    let choices = Choices {
        files: Some(vec![2, 0]),
        ..admin()
    };
    let public = vec![ONE.to_owned(), "udp://public.example:80".to_owned()];
    let source = Source::Magnet {
        link: &link,
        magnet: &magnet,
        public,
        engine: "libtorrent",
    };
    let made = make(source, &choices);
    let task = &made.task;
    assert_eq!((&*task.source, &*task.options.magnet), (&*link, &*link));
    assert_eq!((task.kind, &task.state), (Kind::Bt, &State::Metadata));
    assert_eq!((&*task.name, &*task.engine), ("Film", "libtorrent"));
    assert_eq!(
        task.options.select,
        [2, 0],
        "checked once the files are known"
    );
    assert!(task.options.auto_prio);
    assert_eq!(task.options.public_trackers, ["udp://public.example:80"]);
    assert_eq!(
        task.auto_remove,
        AutoRemove::Seeded,
        "what the settings say"
    );
    assert_eq!(made.log, ["Added (magnet link)"]);
    assert!(made.files.is_empty());
}

#[test]
fn of_a_torrent() {
    let files = [
        ("film.mkv", 900 << 20),
        ("sample.mkv", 5 << 20),
        ("read.me", 10),
    ];
    let content = torrent("Film", &files, ONE, false);
    let made = of_torrent(&content, &admin());
    let task = &made.task;
    assert_eq!((&*task.name, &*task.source), ("Film", "Film.torrent"));
    assert_eq!((task.kind, &task.state), (Kind::Bt, &State::Queued));
    assert_eq!(task.size, (905 << 20) + 10);
    assert!(task.is_folder && task.options.select.is_empty());
    assert_eq!((task.files_total, task.files_chosen), (3, 3));
    assert_eq!(task.options.public_trackers, ["udp://public.example:80"]);
    let rows: Vec<_> = made
        .files
        .iter()
        .map(|f| (&*f.path, f.size, f.priority))
        .collect();
    let expected = [
        ("Film/film.mkv", 900 << 20, 7),
        ("Film/sample.mkv", 5 << 20, 4),
        ("Film/read.me", 10, 4),
    ];
    assert_eq!(rows, expected);
    assert_eq!(task.options.priorities.get("0"), Some(&7));
    let expected = [
        "Added (torrent)",
        "Set the largest video to high priority: Film/film.mkv",
    ];
    assert_eq!(made.log, expected);
}

#[test]
fn of_some_files_of_a_torrent() {
    let files = [("a", 1), ("b", 10), ("c", 100)];
    let content = torrent("Things", &files, ONE, false);
    // One that is not there does not count
    let choices = Choices {
        files: Some(vec![2, 1, 7]),
        ..admin()
    };
    let made = of_torrent(&content, &choices);
    assert_eq!(made.task.size, 110);
    assert_eq!((made.task.files_total, made.task.files_chosen), (3, 2));
    let priorities: Vec<_> = made.files.iter().map(|file| file.priority).collect();
    assert_eq!(priorities, [0, 1, 1]);
    assert_eq!(made.log, ["Added (torrent)"]);
}

/// Hundreds of thousands of files below a folder with a long name: the list
/// would not fit into the memory of a small NAS.
#[test]
fn paths_that_are_too_long() {
    let name = "n".repeat(250);
    let files: Vec<_> = (0..300_000).map(|n| (n.to_string(), 1)).collect();
    let files: Vec<_> = files.iter().map(|(name, size)| (&**name, *size)).collect();
    let made = of_torrent(&torrent(&name, &files, ONE, false), &admin());
    assert!(made.files.is_empty());
    assert_eq!((made.task.size, made.task.files_total), (300_000, 300_000));
}
