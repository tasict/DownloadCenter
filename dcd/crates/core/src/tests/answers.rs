use dcd_compat::json::{Any, decode};
use dcd_compat::number::{round1, round2};
use serde_json::{Value, json};

use super::vectors::{bytes, cases, value};
use super::{NOW, number, some_task, state, text};
use crate::answer::sort;
use crate::names::{clean_name, unique_name};
use crate::options::Options;
use crate::queue::anchor;
use crate::state::{Failure, Kind, State};
use crate::task::{Task, diagnostic_code, group, is_certificate_failure};

#[test]
fn figures_and_places_as_before() {
    for case in cases("task-figures") {
        let (input, wanted) = (&case.input, case.output.unwrap());
        let shown = if let Some(key) = input.get("diag_key") {
            json!(diagnostic_code(
                &bytes(key),
                input["hash"].as_str().unwrap()
            ))
        } else if input.get("kind").is_some() {
            let mut task = Task {
                kind: Kind::from_name(input["kind"].as_str().unwrap()),
                source: text(&input["source"]),
                name: text(&input["name"]),
                temp_dir: text(&input["temp"]),
                move_dir: text(&input["move"]),
                work_dir: text(&input["work"]),
                data_path: text(&input["data"]),
                ..Task::default()
            };
            task.options.magnet = text(&input["options_magnet"]);
            task.options.root = text(&input["options_root"]);
            json!({
                "kind": task.public_kind(),
                "link_name": task.link_name(),
                "in_temp": task.in_temp(),
                "save_dir": task.save_dir(),
                "final_dir": task.final_dir(),
                "root": task.root(None),
            })
        } else {
            let mut task = Task {
                state: state(input["state"].as_str().unwrap(), Kind::Http),
                size: number(&input["size"]),
                done: number(&input["done"]),
                down_total: number(&input["down_total"]),
                up_total: number(&input["up_total"]),
                ..Task::default()
            };
            task.live.down_rate = number(&input["down_rate"]);
            json!({ "progress": task.progress(), "eta": task.eta(), "ratio": task.ratio() })
        };
        assert!(same(&shown, &wanted), "{}: {shown} {wanted}", case.name);
    }
}

/// Whole numbers may be written with or without a fraction.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(name, value)| same(value, &b[name]))
        }
        (a, b) => a == b,
    }
}

#[test]
fn small_rules_of_answers_as_before() {
    for case in cases("task-answer") {
        let (input, wanted) = (&case.input, case.output.unwrap());
        let shown = if let Some(state) = input.get("state") {
            json!({ "group": group(state.as_str().unwrap()) })
        } else if let Some(number) = input.get("number") {
            let number = number.as_f64().unwrap();
            json!({ "one_place": round1(number), "two_places": round2(number) })
        } else if let Some(message) = input.get("error_message") {
            json!({ "certificate": is_certificate_failure(message.as_str().unwrap()) })
        } else if let Some(name) = input.get("wanted_name") {
            json!({ "name": clean_name(name.as_str().unwrap()) })
        } else {
            let mut body = Any::default();
            decode(input["position"].as_str().unwrap().as_bytes(), &mut body).unwrap();
            let (id, after) = anchor(&body).unwrap_or_default();
            json!({ "ok": !id.is_empty(), "anchor": id, "after": after })
        };
        assert!(same(&shown, &wanted), "{}: {shown} {wanted}", case.name);
    }
}

#[test]
fn lists_are_sorted_as_before() {
    let mut cases = cases("task-sort").into_iter();
    // One of them has a state that does not exist, which no task has here
    let real = |id: &&str| *id != "k";
    let tasks: Vec<Task> = (cases.next().unwrap().input["tasks"]
        .as_array()
        .unwrap()
        .iter())
    .filter(|given| given["state"] != "other")
    .map(|given| {
        let mut task = some_task(given["id"].as_str().unwrap(), Kind::Http);
        task.name = text(&given["name"]);
        task.state = state(given["state"].as_str().unwrap(), Kind::Http);
        task.size = number(&given["size"]);
        task.done = number(&given["done"]);
        task.position = number(&given["position"]);
        task.created_at = number(&given["created_at"]);
        task.active_secs = number(&given["active_secs"]);
        task.live.down_rate = number(&given["down_rate"]);
        task
    })
    .collect();
    for case in cases {
        let mut list: Vec<&Task> = tasks.iter().collect();
        let word = |name: &str| case.input[name].as_str().unwrap();
        sort(&mut list, word("sort"), word("order"));
        let ids: Vec<&str> = list.iter().map(|task| task.hash.as_str()).collect();
        let wanted = text(&case.output.unwrap());
        assert_eq!(
            ids,
            wanted.split(' ').filter(real).collect::<Vec<_>>(),
            "{}",
            case.name
        );
    }
}

#[test]
fn options_as_before() {
    for case in cases("task-options") {
        let (given, wanted) = (text(&case.input), case.output.unwrap());
        let mut options = Options::parse(&given);
        // The 1.x daemon dropped what it did not know
        options.other.clear();
        assert_eq!(options.to_json(), wanted["written"], "{}", case.name);
        let whole = decode(given.as_bytes(), &mut Options::default()).is_ok();
        assert_eq!(whole, wanted["whole"], "{}", case.name);
    }
}

#[test]
fn free_names_as_before() {
    for case in cases("unique-name") {
        let input = &case.input;
        let number = u32::try_from(number(&input["n"])).unwrap();
        let name = unique_name(&bytes(&input["name"]), number, input["folder"] == true);
        assert_eq!(value(&name), case.output.unwrap(), "{}", case.name);
    }
}

/// The whole answer for one task of each kind, as the 1.x daemon wrote it.
#[test]
fn a_task_is_answered_field_by_field() {
    let mut url = some_task("aa", Kind::Http);
    url.source = "http://me:secret@files.example/a.iso".to_owned();
    url.state = State::Failed(Failure {
        code: "dl_1".to_owned(),
        message: "Download failed (unknown error) (The certificate of h is not trusted)".to_owned(),
    });
    url.temp_dir = "/share/Download".to_owned();
    url.work_dir = "/share/@DownloadCenterTemp/aa".to_owned();
    url.caller = "Download Center".to_owned();
    url.created_at = NOW;
    url.size = 3;
    url.done = 1;
    let display = |path: &str| path.replacen("/share", "", 1);
    let line = |task: &Task| dcd_compat::json::string(&task.answer(display)).unwrap();
    assert_eq!(
        line(&url),
        r#"{"id":"aa","name":"aa","kind":"url","proto":"http","source":"http://me:%2A%2A%2A@files.example/a.iso","owner":"alice","state":"error","user_paused":false,"sched_paused":false,"wake_time":0,"position":0,"size":3,"done":1,"progress":33.3,"down_rate":0,"up_rate":0,"eta":-1,"peers":0,"seeds":0,"ratio":0,"up_total":0,"active_secs":0,"created_at":1760000000,"started_at":0,"finished_at":0,"error":{"certificate":true,"code":"dl_1","message":"Download failed (unknown error) (The certificate of h is not trusted)"},"folder":"/Download","move_to":"","location":"/@DownloadCenterTemp/aa","in_temp":true,"auto_remove":"","files_total":0,"files_chosen":0,"is_folder":false,"comment":"","engine":"","sequential":false,"caller":"Download Center","proxy":"auto","skip_cert_check":false}"#
    );
    let mut torrent = some_task("bb", Kind::Bt);
    torrent.state = State::Seeding;
    torrent.data_path = "/share/Download/bb".to_owned();
    torrent.down_total = 4;
    torrent.up_total = 1;
    torrent.live.bitfield = "ff".to_owned();
    torrent.live.pieces = 8;
    let answer = torrent.answer(display).with_pieces(&torrent);
    assert_eq!(
        dcd_compat::json::string(&answer).unwrap(),
        r#"{"id":"bb","name":"bb","kind":"torrent","proto":"bt","source":"bb.torrent","owner":"alice","state":"seeding","user_paused":false,"sched_paused":false,"wake_time":0,"position":0,"size":0,"done":0,"progress":0,"down_rate":0,"up_rate":0,"eta":-1,"peers":0,"seeds":0,"ratio":0.25,"up_total":1,"active_secs":0,"created_at":0,"started_at":0,"finished_at":0,"error":null,"folder":"","move_to":"","location":"/Download/bb","auto_remove":"","files_total":0,"files_chosen":0,"is_folder":false,"comment":"","engine":"","sequential":false,"caller":"","peers_known":0,"no_peers_since":0,"peer_searches":0,"metadata_since":0,"bitfield":"ff","pieces":8}"#
    );
}
