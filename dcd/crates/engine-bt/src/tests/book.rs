//! What is believed of what dc-bt says, and what that means for a torrent.

use dcd_engine::State;
use serde_json::{Value, json};
use tokio::sync::oneshot::{self, Receiver};

use super::request::facts;
use crate::book::{Book, News, Phase, Torrent};
use crate::wire::{AddResult, ReadResult, read};

fn hear(book: &mut Book, message: Value) -> Result<News, String> {
    book.hear(read(message.to_string().as_bytes()).unwrap())
}

fn hears(book: &mut Book, message: Value) -> News {
    let text = message.to_string();
    hear(book, message).unwrap_or_else(|why| panic!("{text}: {why}"))
}

fn refuses(book: &mut Book, message: Value) {
    let text = message.to_string();
    assert!(hear(book, message).is_err(), "{text}");
}

fn entry(id: u64, more: Value) -> Value {
    let mut entry = json!({
        "id": id, "state": "downloading", "paused": false, "goal_reached": false, "error": null,
        "wanted": 100, "done": 0, "uploaded": 0, "downloaded": 0, "down": 0, "up": 0, "peers": 0,
        "seeds": 0, "found": 0, "copies": null, "complete_seen": null, "dht": false,
        "dht_peers": 0, "dht_reply": null, "pieces": 0,
    });
    for (key, value) in more.as_object().unwrap() {
        entry[key] = value.clone();
    }
    entry
}

fn changes(number: u64, heard: u64, torrents: &[Value]) -> Value {
    json!({"changes": {"number": number, "heard": heard, "more": false, "torrents": torrents}})
}

/// A torrent with four files and four pieces, as after its `read`.
fn torrent(book: &mut Book, name: &str) -> (u64, Receiver<AddResult>) {
    let mut torrent = Torrent::new(name.to_owned(), false);
    let facts = facts(4);
    torrent.choice = facts.everything();
    let (tell, _read) = oneshot::channel::<ReadResult>();
    torrent.waiting.read = Some(tell);
    let (tell, added) = oneshot::channel();
    torrent.waiting.added = Some(tell);
    let id = book.begin(torrent, &[name]);
    let summary = json!({
        "files": 4, "size": 100, "pieces": 4, "piece_length": 25, "private": false,
    });
    hears(
        book,
        json!({"read": {"id": id, "result": {"torrent": summary}}}),
    );
    (id, added)
}

/// The same when it was added with the last message.
fn added(book: &mut Book, name: &str) -> u64 {
    let (id, _) = torrent(book, name);
    book.sent += 1;
    let sent = book.sent;
    let torrent = book.torrent(id).unwrap();
    (torrent.told, torrent.chosen) = (sent, sent);
    let result = json!({"resumed": false, "uploaded": 0});
    hears(book, json!({"added": {"id": id, "result": result}}));
    id
}

#[test]
fn how_a_torrent_is() {
    let mut book = Book::new(2);
    let id = added(&mut book, "a");
    let status = |book: &mut Book| book.torrent(id).unwrap().status();
    assert_eq!(status(&mut book), None);
    assert!(!book.is_current(3, None));
    let news = hears(
        &mut book,
        changes(1, 3, &[entry(id, json!({"paused": true}))]),
    );
    assert!(news.is_whole && !news.is_gap && book.is_current(3, None));
    let new = status(&mut book).unwrap();
    assert_eq!(
        (new.state, new.total, &new.bitfield[..]),
        (State::Paused, 100, "0")
    );

    // The same said again is the same
    let same = status(&mut book).unwrap();
    assert!(std::sync::Arc::ptr_eq(&new, &same));
    hears(
        &mut book,
        changes(2, 3, &[entry(id, json!({"paused": true}))]),
    );
    assert!(std::sync::Arc::ptr_eq(&new, &status(&mut book).unwrap()));

    // Pieces, files, and at last everything
    hears(&mut book, json!({"pieces": {"id": id, "have": "e"}}));
    hears(&mut book, json!({"complete": {"id": id, "files": "c"}}));
    assert_eq!(status(&mut book).unwrap().bitfield, "0");
    hears(
        &mut book,
        changes(3, 3, &[entry(id, json!({"pieces": 3, "done": 75}))]),
    );
    let some = status(&mut book).unwrap();
    assert_eq!(
        (&some.bitfield[..], some.written, some.completed),
        ("e", false, 75)
    );
    hears(&mut book, json!({"pieces": {"id": id, "have": "f"}}));
    hears(&mut book, json!({"complete": {"id": id, "files": "f"}}));
    let all = json!({"pieces": 4, "done": 100, "state": "seeding"});
    hears(&mut book, changes(4, 3, &[entry(id, all.clone())]));
    let whole = status(&mut book).unwrap();
    assert!(whole.written && whole.seeding && whole.state == State::Active);

    // Enough of it
    let mut enough = all;
    enough["goal_reached"] = true.into();
    enough["paused"] = true.into();
    hears(&mut book, changes(5, 3, &[entry(id, enough)]));
    let ended = status(&mut book).unwrap();
    assert!(ended.state == State::Complete && ended.seeding && ended.written);
}

/// Complete is only what was judged after the choice was heard of.
#[test]
fn another_choice_of_files() {
    let mut book = Book::new(2);
    let id = added(&mut book, "a");
    let none = [].into();
    let some = facts(4).choice(Some(&[1]), &none).unwrap();
    let two = facts(4).choice(Some(&[1, 2]), &none).unwrap();
    book.torrent(id).unwrap().choice = some;
    hears(&mut book, json!({"complete": {"id": id, "files": "4"}}));
    let finished = |pieces: u64| entry(id, json!({"state": "finished", "pieces": pieces}));
    hears(&mut book, changes(1, 3, &[finished(0)]));
    let written = |book: &mut Book| book.torrent(id).unwrap().status().unwrap().written;
    assert!(written(&mut book));
    // One more is wanted
    book.sent = 4;
    let torrent = book.torrent(id).unwrap();
    (torrent.told, torrent.chosen) = (4, 4);
    torrent.choice = two;
    torrent.touch();
    assert!(!written(&mut book) && !book.is_current(4, Some("a")));
    // Said before it was heard of
    hears(&mut book, changes(2, 3, &[finished(0)]));
    assert!(!written(&mut book));
    hears(&mut book, changes(3, 4, &[finished(0)]));
    assert!(!written(&mut book) && book.is_current(4, None));
    hears(&mut book, json!({"complete": {"id": id, "files": "6"}}));
    assert!(!written(&mut book));
    hears(&mut book, changes(4, 4, &[finished(0)]));
    assert!(written(&mut book));
    // None at all is not everything
    let torrent = book.torrent(id).unwrap();
    torrent.choice = crate::request::Choice::default();
    torrent.touch();
    assert!(!written(&mut book));
}

/// An error that stops it is one of the task. One that does not is said once.
#[test]
fn errors() {
    let mut book = Book::new(2);
    let id = added(&mut book, "a");
    let error = |text: &str, stopped: bool| {
        entry(
            id,
            json!({"error": {
                "text": text, "operation": "file_write", "errno": 28, "file": 0, "access": null,
                "stopped": stopped,
            }}),
        )
    };
    let full = "No space left on device";
    let news = hears(&mut book, changes(1, 3, &[error(full, false)]));
    assert!(
        news.lines.len() == 1 && news.lines[0].contains(full),
        "{:?}",
        news.lines
    );
    let status = |book: &mut Book| book.torrent(id).unwrap().status().unwrap();
    assert_eq!(status(&mut book).state, State::Active);
    assert_eq!(status(&mut book).error_message, "");
    let news = hears(&mut book, changes(2, 3, &[error(full, false)]));
    assert!(news.lines.is_empty());
    let news = hears(&mut book, changes(3, 3, &[error("File exists", true)]));
    assert!(news.lines.is_empty());
    let failed = status(&mut book);
    assert_eq!(
        (
            failed.state,
            &failed.error_code[..],
            &failed.error_message[..]
        ),
        (State::Error, "libtorrent", "File exists")
    );
    // What is wrong with the torrent itself comes first
    let torrent = book.torrent(id).unwrap();
    torrent.fault = Some("another".to_owned());
    torrent.touch();
    assert_eq!(status(&mut book).error_message, "another");
}

/// A list can come in parts, and counts when the last one is there.
#[test]
fn a_list_in_parts() {
    let mut book = Book::new(2);
    let (a, b) = (added(&mut book, "a"), added(&mut book, "b"));
    let mut part = changes(1, 4, &[entry(a, json!({}))]);
    part["changes"]["more"] = true.into();
    let news = hears(&mut book, part);
    assert!(!news.is_whole && !book.is_current(4, None));
    assert!(book.torrent(a).unwrap().status().is_none());
    let news = hears(&mut book, changes(2, 4, &[entry(b, json!({}))]));
    assert!(news.is_whole && book.is_current(4, None));
    assert_eq!(book.tasks().count(), 2);
    // One of them leaves in between
    let mut part = changes(3, 4, &[entry(a, json!({}))]);
    part["changes"]["more"] = true.into();
    hears(&mut book, part);
    book.torrent(a).unwrap().phase = Phase::Leaving;
    hears(&mut book, json!({"removed": {"id": a}}));
    hears(&mut book, changes(4, 4, &[]));
    assert!(book.torrent(a).is_none() && book.added("a").is_none());
    assert_eq!(book.tasks().count(), 1);
}

/// There is an end to a list whose rest is said to come: it has nothing more to
/// say about a torrent, and nothing about one that is not there.
#[test]
fn a_list_without_an_end() {
    let mut book = Book::new(2);
    let (a, _) = (added(&mut book, "a"), added(&mut book, "b"));
    let part = |number: u64, id: u64| {
        let mut part = changes(number, 4, &[entry(id, json!({}))]);
        part["changes"]["more"] = true.into();
        part
    };
    hears(&mut book, part(1, a));
    refuses(&mut book, part(2, a));
    let mut book = Book::new(2);
    added(&mut book, "a");
    refuses(&mut book, part(1, 77));
}

#[test]
fn numbers_of_messages() {
    let mut book = Book::new(5);
    assert!(!hears(&mut book, changes(1, 3, &[])).is_gap);
    assert!(hears(&mut book, changes(3, 3, &[])).is_gap);
    assert!(!hears(&mut book, changes(4, 5, &[])).is_gap);
    // Before what it had heard, and what nobody has said
    refuses(&mut book, changes(5, 4, &[]));
    refuses(&mut book, changes(6, 6, &[]));
}

/// None of these can be, whatever was sent.
#[test]
fn what_cannot_be() {
    let new = || {
        let mut book = Book::new(2);
        let id = added(&mut book, "a");
        (book, id)
    };
    let bad = |id: u64| {
        let part =
            |files: Value| json!({"files": {"id": id, "from": 0, "total": 4, "files": files}});
        vec![
            // Nobody asked
            json!({"settings": {"result": "done"}}),
            json!({"read": {"id": id, "result": "magnet"}}),
            json!({"added": {"id": id, "result": {"folder": 2}}}),
            json!({"metadata": {"id": id, "torrent": {
                "files": 4, "size": 100, "pieces": 4, "piece_length": 25, "private": false,
            }}}),
            json!({"info": {"id": id, "result": {"length": 2}}}),
            json!({"refreshed": {"id": id, "done": true}}),
            json!({"removed": {"id": id}}),
            json!({"forgotten": {"infohash": "a", "result": "none"}}),
            json!({"peers": {"id": id, "peers": []}}),
            json!({"trackers": {"id": id, "from": 0, "total": 0, "trackers": []}}),
            part(json!([])),
            // Nobody knows it
            json!({"pieces": {"id": 77, "have": "8"}}),
            changes(1, 3, &[entry(77, json!({}))]),
            // Another number than there are
            json!({"pieces": {"id": id, "have": "80"}}),
            json!({"complete": {"id": id, "files": ""}}),
            changes(1, 3, &[entry(id, json!({"pieces": 1}))]),
            changes(1, 3, &[entry(id, json!({"state": "metadata"}))]),
            // It was told about this one
            changes(1, 3, &[]),
        ]
    };
    let count = bad(1).len();
    for at in 0..count {
        let (mut book, id) = new();
        refuses(&mut book, bad(id).swap_remove(at));
    }
}

/// Lists of files go on where they were, and name nothing outside the folder.
#[test]
fn lists_of_files() {
    let ask = |answer: Value, from: u64| {
        let mut book = Book::new(2);
        let id = added(&mut book, "a");
        let (tell, mut part) = oneshot::channel();
        book.torrent(id)
            .unwrap()
            .waiting
            .files
            .push_back((from, tell));
        let mut answer = json!({"files": answer});
        answer["files"]["id"] = id.into();
        hear(&mut book, answer).map(|_| part.try_recv().unwrap().files.len())
    };
    let file = |number: u64, path: &str| json!([number, path, 5, 0, false]);
    let list = |from: u64, total: u64, files: &[Value]| json!({"from": from, "total": total, "files": files});
    assert_eq!(ask(list(0, 4, &[file(0, "a"), file(1, "b")]), 0), Ok(2));
    assert_eq!(ask(list(2, 4, &[file(2, "a"), file(3, "b")]), 2), Ok(2));
    for (answer, from) in [
        (list(0, 3, &[file(0, "a")]), 0),
        (list(1, 4, &[file(1, "a")]), 0),
        (list(0, 4, &[]), 0),
        (list(0, 4, &[file(1, "a")]), 0),
        (list(0, 4, &[file(0, "a"), file(2, "b")]), 0),
        (list(3, 4, &[file(3, "a"), file(4, "b")]), 3),
        (list(0, 4, &[file(0, "../a")]), 0),
        (list(0, 4, &[file(0, "/a")]), 0),
    ] {
        assert!(ask(answer.clone(), from).is_err(), "{answer}");
    }
}

/// Whoever waits hears of it when a torrent, or dc-bt, is gone.
#[test]
fn nothing_is_waited_for_in_vain() {
    let mut book = Book::new(2);
    let (id, mut waits) = torrent(&mut book, "a");
    hears(
        &mut book,
        json!({"added": {"id": id, "result": {"engine": "no"}}}),
    );
    assert!(matches!(waits.try_recv(), Ok(AddResult::Engine(_))));
    assert!(book.torrent(id).is_none() && book.task("a").is_none());
    let (_, mut waits) = torrent(&mut book, "a");
    let (tell, mut settings) = oneshot::channel();
    book.settings.push_back(tell);
    book.close();
    assert!(book.is_over && book.sent == 2);
    assert!(waits.try_recv().is_err() && settings.try_recv().is_err());
    assert!(book.task("a").is_none());
}

/// Lists of files are only asked for when they can have changed.
#[test]
fn files_that_changed() {
    let mut book = Book::new(2);
    let id = added(&mut book, "a");
    let is_new = |book: &mut Book| book.torrent(id).unwrap().has_new_files();
    assert!(is_new(&mut book) && !is_new(&mut book));
    hears(&mut book, changes(1, 3, &[entry(id, json!({"up": 5}))]));
    assert!(!is_new(&mut book));
    hears(&mut book, json!({"pieces": {"id": id, "have": "8"}}));
    hears(&mut book, changes(2, 3, &[entry(id, json!({"pieces": 1}))]));
    assert!(is_new(&mut book) && !is_new(&mut book));
    book.torrent(id).unwrap().keep_new_files();
    assert!(is_new(&mut book));
}
