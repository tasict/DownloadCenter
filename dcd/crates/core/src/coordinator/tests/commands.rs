//! What users ask for, and the routines.

use std::collections::BTreeMap;
use std::fs;

use dcd_engine::Command as Asked;
use dcd_net::Proxies;

use super::disk::STAGING;
use super::{Handed, NewSource, PATIENCE, Time, World, hash, pause, remove, resume, torrent};
use crate::coordinator::Facts;
use crate::error::Error;
use crate::queue::{Near, Place};
use crate::settings::{ProxyProfile, Settings};
use crate::state::{Kind, State};
use crate::step::{Answer, Command};
use crate::watch::NoSearch;

#[tokio::test]
async fn a_removed_task_can_be_brought_back_for_a_minute() {
    let world = World::new().await;
    let (torrent, url) = (hash(1), hash(2));
    world.add(&torrent, Kind::Bt).await;
    world.add(&url, Kind::Http).await;
    world.pass(30).await;
    let undo = |hash: &str, owner: Option<&'static str>| {
        let (handle, hash) = (world.handle().clone(), hash.to_owned());
        async move { handle.undo(&hash, owner).await }
    };
    world.command(&url, remove(false)).await;
    world.command(&torrent, remove(false)).await;
    world.pass(50).await;
    assert_eq!(world.snapshot().tasks().len(), 0);
    let history = world.handle().history(None, 0).await.unwrap();
    assert_eq!(history.len(), 2);
    let theirs = world.handle().history(Some("bob"), 0).await.unwrap();
    assert!(theirs.is_empty());

    assert!(matches!(
        undo(&url, Some("bob")).await,
        Err(Error::NotFound)
    ));
    undo(&url, Some("admin")).await.unwrap();
    assert_eq!(world.state(&url), "done");
    let again = undo(&url, None).await;
    assert!(matches!(again, Err(Error::NotFound)), "{again:?}");
    world.pass(12).await;
    assert!(matches!(undo(&torrent, None).await, Err(Error::NotFound)));
    world.come_to_rest().await;
}

/// One that was added with its `.torrent` file needs that again when it comes
/// back, so the file stays as long as that can happen.
#[tokio::test]
async fn the_torrent_file_is_there_as_long_as_it_is_needed() {
    let mut world = World::new().await;
    let task = world.add_torrent(&torrent(1)).await;
    let file = world.torrent_dir().join(format!("{task}.torrent"));
    world.pass(5).await;
    world.command(&task, remove(false)).await;
    world.pass(50).await;
    assert!(world.bt.state().has.is_empty() && file.exists());
    world.handle().undo(&task, None).await.unwrap();
    world.pass(30).await;
    assert_eq!(world.state(&task), "seeding");

    // Its data stays, and it can be added again from the history
    world.command(&task, remove(false)).await;
    world.pass(62).await;
    assert!(file.exists());
    let again = world.add_torrent(&torrent(1)).await;
    assert_eq!(again, task);
    world.pass(5).await;
    world.command(&task, remove(true)).await;
    world.pass(62).await;
    assert!(!file.exists());

    // What an older version left goes a minute after the start
    fs::write(&file, "nobody's").unwrap();
    world.stop().await;
    world.start().await;
    world.pass(62).await;
    assert!(!file.exists());
    world.come_to_rest().await;
}

/// It has the id of a task that the engine and the disk still have to do with.
#[tokio::test]
async fn a_task_that_is_added_again_waits_for_the_old_one() {
    for restarts in [false, true] {
        let mut world = World::new().await;
        let task = hash(1);
        world.add(&task, Kind::Bt).await;
        world.pass(15).await;
        let done = world.task(&task).done;
        assert!(done > 0);
        world.bt.state().refusals = 2;
        world.command(&task, remove(true)).await;
        let handed = world.add(&task, Kind::Bt).await;
        assert!(matches!(handed, Handed::New(_)));
        world.settle().await;
        assert_eq!(world.disk().has_of(&task), done, "nothing is touched yet");
        if restarts {
            world.crash(false, 0).await;
            world.start().await;
        }
        world.pass(6).await;
        let asked: Vec<String> = world
            .bt
            .state()
            .done
            .iter()
            .map(|(_, what)| what.clone())
            .collect();
        let at = |what: &str| asked.iter().rposition(|asked| asked == what).unwrap();
        assert!(at("remove") < at("add"), "{asked:?}");
        assert!(world.task(&task).done < done, "it begins from nothing");
        world.come_to_rest().await;
        assert_eq!(world.snapshot().tasks().len(), 1);
    }
}

/// All of it is asked for before anything is stored.
#[tokio::test]
async fn a_task_that_is_added_again_has_a_log_of_its_own() {
    let world = World::new().await;
    let task = hash(1);
    world.add(&task, Kind::Http).await;
    world.pass(5).await;
    let set = Command::SetProxy("none".to_owned());
    let set = world.handle().command(&task, set);
    let removed = world.handle().command(&task, remove(false));
    let mut new = world.new_task(&task, Kind::Http);
    new.log.push("Added once more".to_owned());
    let added = world.handle().add(new).await.unwrap();
    assert!(matches!(added, Handed::New(_)));
    set.await.unwrap();
    removed.await.unwrap();
    world.settle().await;
    let read = move |db: &dcd_store::Db<'_>| db.task_log(&task, 100);
    let log = world.store().read(read).await.unwrap();
    let lines: Vec<&str> = log.iter().map(|line| line.msg.as_str()).collect();
    assert_eq!(lines, ["Added once more"]);
    world.come_to_rest().await;
}

#[tokio::test]
async fn one_torrent_belongs_to_one_task() {
    let world = World::new().await;
    let first = world.add_torrent(&torrent(1)).await;
    let second = torrent(2);
    let facts = |content: &[u8]| Facts::new(&dcd_torrent::Torrent::parse(content).unwrap());
    let known = world.snapshot().facts(&first).cloned().unwrap();
    assert!(known.has_content_of(&facts(&second)));

    let source = |task: &str| {
        let hash = dcd_torrent::Torrent::parse(&*second)
            .unwrap()
            .info_hash()
            .to_owned();
        NewSource {
            task: task.to_owned(),
            torrent: world.handle().torrents().save(&hash, &second).unwrap(),
            name: "movie".to_owned(),
            hash,
        }
    };
    let new = source("no task");
    let other = new.hash.clone();
    assert!(matches!(
        world.handle().add_source(new).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        world.handle().add_source(source(&first)).await,
        Ok(Handed::New(_))
    ));
    // Both are taken now, whatever is added
    for hash in [&first, &other] {
        let Handed::Taken(by) = world.add(hash, Kind::Bt).await else {
            panic!("{hash} was added twice");
        };
        assert_eq!(by.hash, first);
    }
    world.settle().await;
    let told = world.told(&first).await;
    assert_eq!(told.iter().filter(|name| *name == "task.merged").count(), 1);
}

/// The engine can have it only once.
#[tokio::test]
async fn a_task_whose_torrent_another_one_has_now_is_not_brought_back() {
    let world = World::new().await;
    let first = world.add_torrent(&torrent(1)).await;
    let second = world.add_torrent(&torrent(2)).await;
    world.pass(5).await;
    world.command(&first, remove(false)).await;
    let torrents = world.handle().torrents();
    let source = NewSource {
        task: second,
        torrent: torrents.save(&first, &torrent(1)).unwrap(),
        name: "movie".to_owned(),
        hash: first.clone(),
    };
    let added = world.handle().add_source(source).await;
    assert!(matches!(added, Ok(Handed::New(_))));
    let undone = world.handle().undo(&first, None).await;
    assert!(matches!(undone, Err(Error::NotFound)));
    world.come_to_rest().await;
}

/// It gets nothing from the torrent it has, so it goes on with the other one,
/// also after a start.
#[tokio::test]
async fn a_torrent_that_gets_nothing_goes_on_with_another_source() {
    let mut world = World::unstarted();
    world.settings.torrent.stall_minutes = 5;
    world.start().await;
    let task = world.add_torrent(&torrent(1)).await;
    let content = torrent(2);
    let other = dcd_torrent::Torrent::parse(&*content)
        .unwrap()
        .info_hash()
        .to_owned();
    let source = NewSource {
        task: task.clone(),
        torrent: world.handle().torrents().save(&other, &content).unwrap(),
        name: "movie".to_owned(),
        hash: other.clone(),
    };
    world.handle().add_source(source).await.unwrap();
    world.bt.state().stalls = true;
    world.pass(300).await;
    assert!(world.bt.state().has.contains_key(&task));
    world.pass(130).await;
    let has: Vec<String> = world.bt.state().has.keys().cloned().collect();
    assert_eq!(has, std::slice::from_ref(&other));
    assert!(
        world
            .told(&task)
            .await
            .contains(&"task.source_switched".to_owned())
    );

    world.crash(false, 0).await;
    world.start().await;
    world.pass(5).await;
    let has: Vec<String> = world.bt.state().has.keys().cloned().collect();
    assert_eq!(has, [other]);
    world.bt.state().stalls = false;
    world.come_to_rest().await;
    assert_eq!(world.state(&task), "done");
}

#[tokio::test]
async fn the_queue_is_arranged() {
    let mut world = World::unstarted();
    world.settings.http.max_num = 1;
    world.start().await;
    let ids: Vec<String> = (1..=4).map(hash).collect();
    for id in &ids {
        world.add(id, Kind::Http).await;
    }
    world.pass(2).await;
    let order = |world: &World| -> Vec<String> {
        let snapshot = world.snapshot();
        let queue = snapshot.queue().into_iter();
        queue
            .map(|task| task.hash.trim_start_matches('0').to_owned())
            .collect()
    };
    assert_eq!(order(&world), ["1", "2", "3", "4"]);
    assert_eq!(world.snapshot().rank(&ids[3]), 3);
    world
        .handle()
        .arrange(&ids[3], Place::Top, None)
        .await
        .unwrap();
    assert_eq!(order(&world), ["4", "1", "2", "3"]);
    let near = Near {
        anchor: &ids[3],
        after: true,
    };
    let moved = vec![ids[2].clone(), ids[1].clone()];
    world
        .handle()
        .arrange_near(moved, near, None)
        .await
        .unwrap();
    assert_eq!(order(&world), ["4", "2", "3", "1"]);
    world.come_to_rest().await;
}

#[tokio::test]
async fn an_answer_that_an_engine_owes_comes_when_the_engine_is_gone() {
    let world = World::new().await;
    let task = hash(1);
    world.add(&task, Kind::Bt).await;
    world.pass(5).await;
    world.bt.state().holds = true;
    let search = world.handle().command(&task, Command::FindPeers);
    let limits = Command::SetLimits { down: 1000, up: 0 };
    let limits = world.handle().command(&task, limits);
    world.settle().await;
    world.bt.disconnect("it crashed", 0);
    world.settle().await;
    let search = tokio::time::timeout(PATIENCE, search).await;
    let search = search.expect("nobody answers").unwrap();
    assert!(
        matches!(search, Answer::NoSearch(NoSearch::NotRunning)),
        "{search:?}"
    );
    // It is what the user wants, and the engine will be told
    limits.await.unwrap();
    world.bt.let_go();
    world.bt.connect();
    world.pass(3).await;
    let set = Asked::SetLimits { down: 1000, up: 0 };
    assert!(world.bt.state().commands.contains(&(task.clone(), set)));
    world.come_to_rest().await;
}

#[tokio::test]
async fn new_settings_count_at_once() {
    let mut world = World::new().await;
    world.add(&hash(1), Kind::Http).await;
    world.pass(3).await;
    let applied = world.urls.state().applied.len();
    let save = async |world: &World, change: &dyn Fn(&mut crate::settings::Settings)| {
        let mut settings = crate::settings::Settings::clone(&world.snapshot().settings);
        change(&mut settings);
        let passwords = BTreeMap::new();
        world
            .handle()
            .save_settings(settings, passwords)
            .await
            .unwrap();
        world.settle().await;
    };
    save(&world, &|settings| settings.history_days = 3).await;
    assert_eq!(
        world.urls.state().applied.len(),
        applied,
        "that is not for engines"
    );
    save(&world, &|settings| {
        settings.torrent.dht = !settings.torrent.dht
    })
    .await;
    assert_eq!(world.urls.state().applied.len(), applied + 1);
    save(&world, &|settings| {
        settings.schedule.enabled = true;
        for day in &mut settings.schedule.days.0 {
            *day = "0".repeat(24);
        }
    })
    .await;
    let events = world.events().await;
    let told = events
        .iter()
        .filter(|event| event.kind == "schedule.changed");
    assert_eq!(told.count(), 1);
    world.pass(2).await;
    assert_eq!(world.state(&hash(1)), "queued");
    world.crash(false, 0).await;
    world.start().await;
    let settings = world.snapshot().settings.clone();
    assert!(settings.schedule.enabled && settings.history_days == 3);
}

/// Whoever builds the request for the engine reads it from the database.
#[tokio::test]
async fn the_login_of_a_task_is_there_when_its_engine_is_asked() {
    let world = World::new().await;
    let task = hash(1);
    let mut new = world.new_task(&task, Kind::Http);
    // Whoever adds a task has already found out where it goes
    new.task.work_dir = format!("{STAGING}{task}");
    new.login = Some("bob\0secret".to_owned());
    world.faults.fail_batches(1);
    world.handle().add(new).await.unwrap();
    world.settle().await;
    assert_eq!(world.urls.state().logins, []);
    world.pass(5).await;
    let login = ("bob".to_owned(), "secret".to_owned());
    assert_eq!(world.urls.state().logins, [login]);
}

#[tokio::test]
async fn whoever_removed_a_task_can_wait_until_it_is_gone() {
    let world = World::new().await;
    let (url, torrent) = (hash(1), hash(2));
    for (hash, kind) in [(&url, Kind::Http), (&torrent, Kind::Bt)] {
        world.add(hash, kind).await;
    }
    world.pass(2).await;
    let gone = |hash: &String| {
        let (handle, hash) = (world.handle().clone(), hash.clone());
        tokio::spawn(async move {
            let gone = tokio::time::timeout(PATIENCE, handle.gone(&hash));
            gone.await.expect("there is nothing to wait for");
        })
    };
    // It is not removed, or not there
    gone(&url).await.unwrap();
    gone(&hash(3)).await.unwrap();

    world.gate.close(Some(&url));
    world.bt.state().holds = true;
    let mut waiting = Vec::new();
    for hash in [&url, &torrent] {
        world.command(hash, remove(true)).await;
        waiting.push(gone(hash));
    }
    world.wait_for(|| world.gate.waiting() > 0).await;
    world.settle_unless_held().await;
    assert!(waiting.iter().all(|waiting| !waiting.is_finished()));
    world.gate.open();
    waiting.remove(0).await.unwrap();
    assert!(!world.disk().work.contains_key(&url));
    // The engine for torrents does not answer
    world.time.pass(9);
    world.settle_unless_held().await;
    assert!(!waiting[0].is_finished());
    world.time.pass(1);
    waiting.remove(0).await.unwrap();

    world.bt.let_go();
    world.settle().await;
    world.add(&url, Kind::Http).await;
    world.pass(2).await;
    world.gate.close(Some(&url));
    for is_undone in [true, false] {
        world.command(&url, remove(false)).await;
        let waiting = gone(&url);
        world.settle_unless_held().await;
        assert!(!waiting.is_finished());
        match is_undone {
            true => world.handle().undo(&url, None).await.unwrap(),
            false => drop(world.add(&url, Kind::Http).await),
        }
        waiting.await.unwrap();
    }
    world.come_to_rest().await;
}

/// Whoever adds a task when the settings are saved goes by the new ones, and so
/// does an engine when it is given a task again because of them.
#[tokio::test]
async fn new_proxies_are_known_before_anybody_needs_them() {
    let mut world = World::new().await;
    world.add(&hash(1), Kind::Http).await;
    world.pass(5).await;
    let mut settings = Settings::clone(&world.snapshot().settings);
    settings.proxy.url_default = "p1".to_owned();
    settings.proxy.profiles = vec![ProxyProfile {
        id: "p1".to_owned(),
        name: "Office".to_owned(),
        kind: "http".to_owned(),
        host: "proxy.example".to_owned(),
        port: 8080,
        ..ProxyProfile::default()
    }];
    let saved = world.handle().save_settings(settings, BTreeMap::new());
    saved.await.unwrap();
    assert_eq!(world.net.proxies().profiles.len(), 1);
    world.pass(5).await;
    assert_eq!(world.urls.state().proxies, [0, 1]);

    world.crash(false, 0).await;
    world.net.set_proxies(Proxies::default());
    world.start().await;
    assert_eq!(world.net.proxies().profiles.len(), 1);
    world.come_to_rest().await;
}

/// Also when there is no task to which it would make a difference.
#[tokio::test]
async fn everybody_sees_what_the_timetable_says() {
    let mut world = World::unstarted();
    world.settings.schedule.enabled = true;
    for day in &mut world.settings.schedule.days.0 {
        *day = "02".repeat(12);
    }
    world.start().await;
    for _ in 0..3 {
        world.settle().await;
        let snapshot = world.snapshot();
        let (at, next) = snapshot.next_mode.unwrap();
        assert_ne!(snapshot.mode, next);
        world.time.pass(at - world.time.now().unix);
        world.settle().await;
        assert_eq!(world.snapshot().mode, next);
    }
}

#[tokio::test]
async fn the_details_tell_about_sources_and_trackers() {
    let world = World::new().await;
    let (url, link) = (hash(1), hash(2));
    world.add(&url, Kind::Http).await;
    world.bt.state().stalls = true;
    let task = world.add_torrent(&torrent(1)).await;
    let mut new = world.new_task(&link, Kind::Bt);
    new.task.options.trackers = vec!["https://more.example/".to_owned()];
    world.handle().add(new).await.unwrap();
    world.pass(120).await;

    let public = ["https://one.example/", "https://list.example/"].map(str::to_owned);
    let snapshot = world.snapshot();
    let info = |hash: &str| {
        let info = snapshot.tracker_info(hash, &public);
        info.map(|info| (info.count, info.public_missing))
    };
    assert_eq!(info(&url), None);
    assert_eq!(info(&task), Some((1, 1)));
    let of_link = info(&link).unwrap();
    assert_eq!(of_link.1, 2);

    let handle = world.handle();
    assert!(matches!(handle.health(&url).await, Err(Error::Unsupported)));
    assert!(matches!(handle.health("none").await, Err(Error::NotFound)));
    let health = handle.health(&task).await.unwrap();
    assert!(health.running, "{health:?}");
    assert!(health.dht.is_some_and(|dht| !dht.available));
    assert_eq!(health.last_seen_complete, 7);
    world.bt.disconnect("it crashed", 0);
    world.settle().await;
    let health = world.handle().health(&task).await.unwrap();
    assert_eq!(health.last_seen_complete, 0, "nobody says so now");
    world.bt.state().stalls = false;
    world.come_to_rest().await;
}

#[tokio::test]
async fn a_task_without_space_waits_for_its_user() {
    let mut world = World::unstarted();
    world.settings.disk_low_mb = 100;
    world.start().await;
    world.add(&hash(1), Kind::Http).await;
    world.urls.state().stalls = true;
    let free = |world: &World, mib: i64| {
        *world.running().files.free.lock().unwrap() = Some(mib << 20);
    };
    free(&world, 1000);
    world.pass(130).await;
    assert_eq!(world.state(&hash(1)), "downloading");
    free(&world, 10);
    world.pass(61).await;
    world.wait_for(|| world.state(&hash(1)) == "paused").await;
    free(&world, 1000);
    world.urls.state().stalls = false;
    world.command(&hash(1), resume()).await;
    world.come_to_rest().await;
}

/// They are asked for before anybody waits for an answer.
#[tokio::test]
async fn commands_for_many_tasks_do_not_wait_for_each_other() {
    let world = World::new().await;
    for number in 1..=20 {
        world.add(&hash(number), Kind::Http).await;
    }
    world.settle().await;
    let ask = |number| world.handle().command(&hash(number), pause());
    let answers: Vec<_> = (1..=21).map(ask).collect();
    let mut failed = 0;
    for answer in answers {
        failed += usize::from(answer.await.is_err());
    }
    assert_eq!(failed, 1, "there is no task 21");
    let is_paused = |task: &std::sync::Arc<crate::task::Task>| task.state == State::Paused;
    world.settle().await;
    assert!(world.snapshot().tasks().all(is_paused));
}

/// The engine was asked for its tasks before it got a new one, and the answer
/// comes after that.
#[tokio::test]
async fn an_answer_that_is_older_than_a_task_says_nothing_about_it() {
    let world = World::new().await;
    let (first, second) = (hash(1), hash(2));
    world.add(&first, Kind::Http).await;
    world.pass(5).await;
    world.urls.state().holds_listings = true;
    world.pass(2).await;
    world.command(&first, pause()).await;
    world.add(&second, Kind::Http).await;
    world.settle().await;
    assert!(world.urls.state().has.contains_key(&second));
    world.urls.let_go();
    world.settle().await;
    let done = world.urls.state().done.clone();
    let times = |what: &str| done.iter().filter(|(_, done)| done == what).count();
    assert_eq!(times("add"), 2, "it did not lose the new one");
    assert_eq!(times("pause"), 1, "nor goes the old one on");
    world.come_to_rest().await;
}

/// The engine dropped a task by itself. By the time its list says so, the task
/// was added again.
#[tokio::test]
async fn an_answer_that_is_older_than_a_task_does_not_say_that_it_is_gone() {
    let world = World::new().await;
    let task = hash(1);
    world.add(&task, Kind::Http).await;
    world.pass(5).await;
    let adds = || {
        let state = world.urls.state();
        state.done.iter().filter(|(_, what)| what == "add").count()
    };
    world.urls.state().has.clear();
    world.urls.state().holds_listings = true;
    world.pass(2).await;
    let limits = Command::SetLimits { down: 1000, up: 0 };
    let _ = world.handle().command(&task, limits).await;
    world.pass(1).await;
    assert_eq!(adds(), 2);
    world.urls.let_go();
    world.pass(2).await;
    assert_eq!(adds(), 2, "once was enough");
    world.come_to_rest().await;
}
