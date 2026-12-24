//! Commands, against what 1.5.1 said to the same, word for word.

use dcd_auth::Scope;
use dcd_core::{Cause, Failure, FileMove, Kind as TaskKind, Mover, Way};
use dcd_i18n::Language;

use super::vectors::cases;
use super::*;
use crate::Reply;
use crate::commands::list::progress;

const TCH: &str = "TCH";

fn language(code: &str) -> Language {
    Language::from_code(code).unwrap()
}

fn state(name: &str, message: &str) -> State {
    match name {
        "queued" => State::Queued,
        "metadata" => State::Metadata,
        "downloading" => State::Downloading,
        "paused" => State::Paused,
        "seeding" => State::Seeding,
        "done" => State::Done,
        "error" => State::Failed(Failure {
            code: String::new(),
            message: message.to_owned(),
        }),
        other => panic!("{other}"),
    }
}

/// A task as the file has it.
fn task(value: &Value) -> Task {
    let text = |name: &str| value[name].as_str().unwrap().to_owned();
    let number = |name: &str| value[name].as_i64().unwrap();
    let mut task = Task::default();
    task.hash = text("id");
    task.owner = text("owner");
    task.kind = TaskKind::from_name(&text("kind"));
    task.name = text("name");
    task.state = state(&text("state"), &text("error_message"));
    task.position = number("position");
    task.size = number("size");
    task.done = number("done");
    task.up_total = number("up_total");
    task.down_total = number("down_total");
    task.user_paused = value["user_paused"].as_bool().unwrap();
    task.live.down_rate = number("down_rate");
    task.live.up_rate = number("up_rate");
    task
}

fn made(id: &str, owner: &str, name: &str) -> Task {
    let mut task = Task::default();
    task.hash = id.repeat(40 / id.len());
    task.owner = owner.to_owned();
    task.name = name.to_owned();
    task
}

impl World {
    async fn says(&self, by: &Principal, code: &str, message: &str) -> Reply {
        let language = Some(language(code));
        self.notifications().command(by, language, message).await
    }

    /// The answer in English.
    async fn reply(&self, by: &Principal, message: &str) -> String {
        self.says(by, "ENG", message).await.reply
    }
}

#[tokio::test]
async fn as_1_5_1() {
    let cases = cases("chat-command");
    let tasks = cases[0].input["tasks"].as_array().unwrap();
    let world = World::new().await;
    let now = cases[0].input["now"].as_i64().unwrap();
    world.time.advance(now.abs_diff(world.now()));
    let (mut commands, mut figures) = (0, 0);
    for case in &cases[1..] {
        let want = case.output.as_ref().unwrap();
        if let Some(name) = case.input.get("progress_of") {
            let mut tasks = tasks.iter().filter(|task| task["name"] == *name);
            let task = task(tasks.next().unwrap());
            for (code, want) in want.as_object().unwrap() {
                assert_eq!(progress(language(code), &task), *want, "{name} {code}");
                figures += 1;
            }
            continue;
        }
        *world.tasks.tasks.lock().unwrap() =
            tasks.iter().map(|value| Arc::new(task(value))).collect();
        world
            .tasks
            .change(|settings| *settings = Settings::default());
        world.inner().lists.lock().unwrap().clear();
        let by = match case.input["user"].as_str().unwrap() {
            "admin" => Principal::pretend("admin", true, Kind::Person),
            name => Principal::pretend(name, false, Kind::Person),
        };
        let code = case.input["lang"].as_str().unwrap();
        let said = case.input["commands"].as_array().unwrap().iter();
        for (message, want) in said.zip(want.as_array().unwrap()) {
            let message = message.as_str().unwrap();
            let reply = world.says(&by, code, message).await;
            assert_eq!(string(&reply).unwrap(), *want, "{code} {message}");
            commands += 1;
        }
    }
    assert!(commands > 200 && figures > 50, "{commands} {figures}");
}

/// Errors of versions up to 1.0 are stored in Chinese.
#[test]
fn errors_within_a_reply() {
    let mut task = made("a", "alice", "a.iso");
    for (code, message, want) in [
        (
            TCH,
            "Connection timed out (timeout after 30s)",
            "錯誤：連線逾時（timeout after 30s）",
        ),
        (TCH, "連線逾時", "錯誤：連線逾時"),
        ("ENG", "連線逾時", "Error: Connection timed out"),
    ] {
        task.state = state("error", message);
        assert_eq!(progress(language(code), &task), want);
    }
}

#[test]
fn states_without_figures() {
    let mut task = made("a", "alice", "a.iso");
    let file_move = FileMove {
        ticket: None,
        cause: Cause::Finished,
    };
    for (state, want) in [
        (State::Checking, "檢查中"),
        (State::Moving(Mover::Files(file_move)), "搬移中"),
        (State::Paused, "已暫停"),
        (State::Queued, "等待中"),
    ] {
        task.state = state;
        assert_eq!(progress(language(TCH), &task), want);
    }
}

#[tokio::test]
async fn rights() {
    let world = World::new().await;
    let by = Principal::pretend("alice", false, Kind::Person).with_scopes([Scope::TasksRead]);
    for (command, scope) in [
        ("/add http://h/x", "tasks:add"),
        ("http://h/x", "tasks:add"),
        ("/pause 1", "tasks:control"),
        ("/resume 1", "tasks:control"),
        ("/retry 1", "tasks:control"),
        ("/del 1", "tasks:remove"),
        ("/speed", "stats:read"),
        ("/disk", "stats:read"),
        ("/limit 2M", "settings:write"),
        ("/sched on", "settings:write"),
    ] {
        let reply = world.says(&by, "ENG", command).await;
        let want = format!("You do not have permission for this command (it needs {scope}).");
        assert_eq!((reply.ok, reply.reply), (false, want), "{command}");
    }
    assert!(world.says(&by, "ENG", "/list").await.ok);
    // Settings are for administrators, whatever a link says
    let all = Principal::pretend("alice", false, Kind::Person);
    assert!(!world.says(&all, "ENG", "/limit 2M").await.ok);
}

/// Only names out of the code are counted, whatever somebody may do.
#[tokio::test]
async fn counts() {
    let world = World::new().await;
    let by = Principal::pretend("alice", false, Kind::Person).with_scopes([Scope::TasksRead]);
    let magnet = format!("magnet:?xt=urn:btih:{}", "0123456789".repeat(4));
    for (command, want) in [
        ("/start", "chat_help"),
        ("/rm 1", "chat_del"),
        ("/list@MyBot", "chat_list"),
        ("/LIST", "chat_list"),
        (&magnet, "chat_add"),
        ("/add https://example.com/a", "chat_add"),
        ("/downloadall /share/secret", "chat_unknown"),
    ] {
        world.reply(&by, command).await;
        let counted = std::mem::take(&mut *world.counted.lock().unwrap());
        assert_eq!(counted, [want], "{command}");
    }
    world.reply(&by, "   ").await;
    assert!(world.counted.lock().unwrap().is_empty());
}

/// The numbers of a list count where it was asked for, for ten minutes.
#[tokio::test]
async fn numbers() {
    let world = World::new().await;
    let (alice, carol) = (person("alice"), person("carol"));
    world.tasks.put(made("a", "alice", "one"));
    world.tasks.put(made("b", "joe", "two"));
    const EXPIRED: &str = "The numbers have expired; send /list again";
    assert_eq!(world.reply(&alice, "/pause 1").await, EXPIRED);
    assert_eq!(world.reply(&alice, "/list").await, "1. one — Waiting");
    assert_eq!(world.reply(&carol, "/pause 1").await, EXPIRED);
    assert_eq!(
        world.reply(&alice, "/pause 2").await,
        "There is no such number"
    );
    world.reply(&carol, "/list").await;
    assert_eq!(world.reply(&carol, "/pause 2").await, "Paused: two");
    assert_eq!(
        world.reply(&carol, "/del 2 CONFIRM").await,
        "Removed from the list: two (the files are kept)"
    );
    assert_eq!(
        world.reply(&carol, "/pause 2").await,
        "This task is no longer on the list"
    );

    world.time.advance(600);
    assert_eq!(world.reply(&alice, "/pause 1").await, "Paused: one");
    world.time.advance(1);
    assert_eq!(world.reply(&alice, "/resume 1").await, EXPIRED);
    assert_eq!(world.reply(&alice, "/resume aaaa").await, "Resumed: one");
}

/// Corrected in 2.0: nothing is kept for people who never come back.
#[tokio::test]
async fn old_lists_go() {
    let world = World::new().await;
    world.tasks.put(made("a", "carol", "one"));
    let (notifications, carol) = (world.notifications(), person("carol"));
    for place in 0..5 {
        let place = place.to_string();
        let list = notifications.obey(language("ENG"), &carol, &place, "/list");
        assert!(list.await.ok);
        world.time.advance(400);
    }
    assert_eq!(world.inner().lists.lock().unwrap().len(), 2);
}

/// `/del` asks first, but whoever writes `confirm` at once is sure.
#[tokio::test]
async fn removal_is_confirmed() {
    let world = World::new().await;
    let alice = person("alice");
    for id in ["a", "b"] {
        world.tasks.put(made(id, "alice", id));
    }
    world.reply(&alice, "/list").await;
    let reply = world.says(&alice, "ENG", "/del 1").await;
    let want = "Remove “a” from the list? The files are kept. To confirm, send /del 1 confirm";
    assert_eq!(reply.reply, want);
    assert_eq!(reply.buttons[0].command, "/del aaaaaaaa confirm");
    assert_eq!(world.tasks.list().len(), 2);
    let done = world.says(&alice, "ENG", &reply.buttons[0].command).await;
    assert!(done.ok && done.task.is_none());
    assert!(world.says(&alice, "ENG", "/del 2 confirm").await.ok);
    assert!(world.tasks.list().is_empty());
}

#[tokio::test]
async fn everything_at_once() {
    let world = World::new().await;
    let alice = person("alice");
    let states = [
        "queued",
        "downloading",
        "error",
        "done",
        "paused",
        "seeding",
    ];
    for (id, name) in ["a", "b", "c", "d", "e", "f"].into_iter().zip(states) {
        let mut task = made(id, "alice", name);
        task.state = state(name, "");
        task.user_paused = name == "paused";
        world.tasks.put(task);
    }
    world.tasks.put(made("0", "joe", "joe's"));
    assert_eq!(world.reply(&alice, "/pause ALL").await, "Paused 4 tasks");
    assert_eq!(world.reply(&alice, "/resume all").await, "Resumed 5 tasks");
    assert_eq!(
        world.reply(&alice, "/retry all").await,
        "/retry needs one task number."
    );
    assert!(!world.tasks.task(&"0".repeat(40)).unwrap().user_paused);

    *world.tasks.refuses.lock().unwrap() = Some(Error::Moving);
    assert_eq!(world.reply(&alice, "/pause all").await, "Paused 0 tasks");
    let refused = world.says(&alice, TCH, "/pause aaaa").await;
    let want = "失敗：這個任務的檔案正在搬移，請等搬移完成後再試。";
    assert_eq!((refused.ok, refused.reply.as_str()), (false, want));
}

fn added(name: &str, id: &str, merged: bool) -> Result<Added, Refused> {
    Ok(Added {
        id: id.repeat(40 / id.len()),
        name: name.to_owned(),
        merged,
    })
}

#[tokio::test]
async fn adding() {
    let world = World::new().await;
    let alice = person("alice");
    world.tasks.put(made("a", "alice", "a.iso"));
    world.tasks.put(made("b", "alice", "b.iso"));
    let duplicate = Refused {
        error: Error::Duplicate,
        task: Some(("c".into(), "c.iso".into())),
    };
    let nameless = Refused {
        error: Error::Duplicate,
        task: Some(("d".into(), String::new())),
    };
    let outcomes = [
        added("b.iso", "b", false),
        added("", "9", false),
        added("a.iso", "a", true),
        Err(duplicate),
        Err(nameless),
        Err(Error::NotForToken(Way::Url).into()),
        Err(Error::NotForToken(Way::Magnet).into()),
        Err(Error::NotForToken(Way::Torrent).into()),
        Err(Error::BadUrl.into()),
        Err(Error::OtherOwner.into()),
        Err(Error::Proxy(dcd_net::ProxyProblem::Required).into()),
    ];
    let outcomes = outcomes.map(|result| LinkOutcome {
        source: "http://h/x".to_owned(),
        result,
    });
    *world.downloads.says.lock().unwrap() = Some(outcomes.to_vec());
    let message =
        "/add one http://h/1 (HTTPS://h/2)\nthunder://eA== x magnet:?xt=1\tftp:// sftp://h/3";
    let reply = world.says(&alice, TCH, message).await;
    let want = [
        "已加入：b.iso（等待中，第 2 位）",
        "已加入：http://h/x（等待中）",
        "已併入既有任務：a.iso",
        "已在清單中：c.iso",
        "已在清單中：http://h/x",
        "不允許加入網址",
        "不允許加入磁力連結",
        "不允許加入 .torrent 檔",
        "無法加入：不支援這種網址",
        "無法加入：duplicate_other_owner",
        "無法加入：系統管理者要求一般使用者必須使用代理，這個任務沒有可用的代理",
    ];
    assert_eq!(reply.reply.lines().collect::<Vec<_>>(), want);
    assert!(reply.ok);
    let last = reply.task.unwrap();
    assert_eq!((last.name.as_str(), last.state), ("a.iso", Some("queued")));
    assert_eq!(reply.buttons[0].command, "/pause aaaaaaaa");
    let asked = world.downloads.links.lock().unwrap().clone();
    let links = [
        "http://h/1",
        "HTTPS://h/2)",
        "thunder://eA==",
        "magnet:?xt=1",
        "sftp://h/3",
    ];
    assert_eq!(
        asked,
        [("alice".to_owned(), links.map(str::to_owned).to_vec())]
    );
}

/// A task can be gone by the time it is looked for, and nothing may be added at
/// all.
#[tokio::test]
async fn adding_without_a_task() {
    let world = World::new().await;
    let alice = person("alice");
    let set = |outcomes: Outcomes| *world.downloads.says.lock().unwrap() = outcomes;
    let refused = world.says(&alice, "ENG", "http://h/x").await;
    let want = "This token may not download to the default folder";
    assert_eq!((refused.ok, refused.reply.as_str()), (false, want));

    let outcome = |result| LinkOutcome {
        source: "http://h/x".to_owned(),
        result,
    };
    set(Some(vec![outcome(added("x", "1", false))]));
    let reply = world.says(&alice, "ENG", "http://h/x").await;
    let want = json!({ "ok": true, "reply": "Added: x (Waiting)", "task": { "id": "1".repeat(40), "name": "x" } });
    assert_eq!(view(&reply), want);
    set(Some(vec![outcome(Err(Error::BadMagnet.into()))]));
    let reply = world.says(&alice, "ENG", "http://h/x").await;
    let want = json!({ "ok": false, "reply": "Could not add: The magnet link is not valid" });
    assert_eq!(view(&reply), want);
}

/// A message can have fifty links.
#[tokio::test]
async fn many_links() {
    let world = World::new().await;
    let message = "http://h/x ".repeat(60);
    world.reply(&person("alice"), &message).await;
    assert_eq!(world.downloads.links.lock().unwrap()[0].1.len(), 50);
}

#[tokio::test]
async fn the_language_of_a_reply() {
    let world = World::new().await;
    let alice = person("alice");
    let unknown = async |language| {
        world
            .notifications()
            .command(&alice, language, "/x")
            .await
            .reply
    };
    let chinese = "看不懂這個指令。傳送 /help 看說明。";
    // As up to 1.4, while nobody has chosen one
    assert_eq!(unknown(None).await, chinese);
    world.speaks("alice", "ENG").await;
    assert_eq!(
        unknown(None).await,
        "Unknown command. Send /help to see the commands."
    );
    assert_eq!(unknown(Some(language(TCH))).await, chinese);
}

#[tokio::test]
async fn free_space() {
    let world = World::new().await;
    let (alice, carol) = (person("alice"), person("carol"));
    let share = world.nas.path("share/Public");
    std::fs::create_dir_all(&share).unwrap();
    let share = share.to_str().unwrap().to_owned();
    world.tasks.change(|settings| {
        settings.temp_dir.clone_from(&share);
        settings.move_dir = share.clone();
    });
    let one = world.reply(&carol, "/disk").await;
    assert!(one.lines().count() == 1 && one.ends_with(" free"), "{one}");
    world.tasks.change(|settings| settings.move_dir += "/new");
    assert_eq!(world.reply(&carol, "/disk").await.lines().count(), 2);
    world.tasks.change(|settings| {
        settings.temp_dir = String::new();
        settings.move_dir = String::new();
    });
    assert_eq!(
        world.reply(&carol, "/disk").await,
        "Could not get the free space."
    );
    // Others have one folder, whatever the settings say
    world.tasks.change(|settings| {
        settings.temp_dir.clone_from(&share);
        settings.move_dir = share.clone() + "/new";
    });
    let own = world.reply(&alice, "/disk").await;
    assert!(own.lines().count() == 1 && !own.contains(&share), "{own}");
}
