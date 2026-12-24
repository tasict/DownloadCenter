//! Adding, with everything that has a say in it.

use std::fs;
use std::time::Duration;

use dcd_net::{Profile, Proxies, ProxyKind, ProxyProblem};

use super::super::{AccountChoice, Added, Asked, Choices, Way, Who};
use super::world::{World, admin, found, hash_of, program, refusal, text, torrent, user};
use crate::error::Error;
use crate::state::{Kind, State};

const TRACKER: &str = "https://files.example/announce";
const URL: &str = "https://files.example/a.iso";

fn film(name: &str) -> Vec<u8> {
    torrent(name, &[(name, 5 << 20)], TRACKER, false)
}

fn into(folder: &str) -> Choices {
    Choices {
        folder: folder.to_owned(),
        ..admin()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_url() {
    let Some(world) = World::new().await else {
        return;
    };
    let added = world.link(URL, &admin()).await.unwrap();
    let expected = Added {
        id: dcd_torrent::link::url_id(URL),
        name: "a.iso".to_owned(),
        merged: false,
    };
    assert_eq!(added, expected);
    let task = world.task(&added.id);
    assert_eq!(task.temp_dir, text(&world.nas.download()));
    assert!(
        task.work_dir
            .ends_with(&format!("@DownloadCenterTemp/{}", added.id))
    );
    assert!(task.created_at > 1_700_000_000);

    // Another way to write the same
    let again = world
        .link("HTTPS://files.example:443/a.iso#x", &admin())
        .await;
    let again = again.unwrap_err();
    assert_eq!(again.error, Error::Duplicate);
    assert_eq!(again.task, Some((added.id.clone(), added.name)));
    // Whose it is, and what it is called, is nobody else's business
    let other = world.link(URL, &user("bob")).await.unwrap_err();
    assert_eq!((other.error, other.task), (Error::OtherOwner, None));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_no_download() {
    let Some(world) = World::new().await else {
        return;
    };
    // The folder is wrong as well, but that is looked at later
    let choices = into("Nowhere");
    for link in [
        "",
        "files.example/a",
        "gopher://h/a",
        "file:///etc/passwd",
        "http://",
    ] {
        assert_eq!(
            refusal(world.link(link, &choices).await),
            Error::BadUrl,
            "{link}"
        );
    }
    for link in ["magnet:?dn=x", "magnet:?xt=urn:btih:123"] {
        assert_eq!(refusal(world.link(link, &choices).await), Error::BadMagnet);
    }
    let result = world.link("scp://files.example/a", &choices).await;
    assert_eq!(refusal(result), Error::NoUrlEngine);
    assert_eq!(refusal(world.link(URL, &choices).await), Error::Folder);
}

/// Right after a start the engine has not said yet what it can do.
#[tokio::test(flavor = "multi_thread")]
async fn the_engine_starts() {
    let Some(world) = World::unconnected().await else {
        return;
    };
    let adding = {
        let adder = world.adder.clone();
        tokio::spawn(async move { adder.add(vec![URL.to_owned()], admin()).await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!adding.is_finished());
    world.urls.connect();
    assert!(adding.await.unwrap()[0].result.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_of_an_administrator() {
    let mut media = String::new();
    let world = World::with(|settings| {
        settings.move_dir = settings.temp_dir.replace("A_DATA/Download", "B_DATA/Media");
        media.clone_from(&settings.move_dir);
    });
    let Some(world) = world.await else {
        return;
    };
    let mut number = 0;
    let mut go = async |choices: &Choices| {
        number += 1;
        let link = format!("https://files.example/{number}");
        let added = world
            .link(&link, choices)
            .await
            .map_err(|refused| refused.error)?;
        let task = world.task(&added.id);
        Ok((task.temp_dir.clone(), task.move_dir.clone()))
    };
    let download = text(&world.nas.download());
    let public = text(&world.nas.a.join("Public"));
    // What the settings say
    assert_eq!(go(&admin()).await, Ok((download.clone(), media.clone())));
    assert_eq!(
        go(&into("Public")).await,
        Ok((public.clone(), media.clone()))
    );
    let to = |folder: &str, move_to: &str| Choices {
        move_to: Some(move_to.to_owned()),
        ..into(folder)
    };
    assert_eq!(
        go(&to("Public", "")).await,
        Ok((public.clone(), String::new()))
    );
    assert_eq!(
        go(&to("", "Public")).await,
        Ok((download.clone(), public.clone()))
    );
    // Nowhere to move it
    assert_eq!(
        go(&to("Public", "Public")).await,
        Ok((public, String::new()))
    );
    assert_eq!(go(&to("", "Gone")).await, Err(Error::Folder));
    assert_eq!(go(&to("", "../etc")).await, Err(Error::Folder));
    assert_eq!(go(&into("homes")).await, Err(Error::Folder));
    fs::remove_dir(world.nas.download()).unwrap();
    assert_eq!(
        go(&admin()).await,
        Err(Error::Folder),
        "the default one is gone"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_of_a_user() {
    let world = World::with(|settings| settings.move_dir.clone_from(&settings.temp_dir));
    let Some(world) = world.await else {
        return;
    };
    let bob = user("bob");
    let home = text(&world.nas.home("bob"));
    let added = world.link(URL, &bob).await.unwrap();
    let task = world.task(&added.id);
    assert_eq!((&task.temp_dir, &*task.move_dir), (&home, ""));
    // They may name their own
    let own = world.nas.files.shown_folder("bob", &world.nas.home("bob"));
    let named = Choices {
        folder: own.clone(),
        move_to: Some(own),
        ..bob.clone()
    };
    world.link("https://files.example/2", &named).await.unwrap();
    for (folder, move_to) in [("Public", None), ("", Some("Public")), ("Download", None)] {
        let choices = Choices {
            folder: folder.to_owned(),
            move_to: move_to.map(str::to_owned),
            ..bob.clone()
        };
        let result = world.link("https://files.example/3", &choices).await;
        assert_eq!(refusal(result), Error::Folder);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_token_may_add() {
    let Some(world) = World::new().await else {
        return;
    };
    let mut choices = program();
    choices.who.ways = super::super::Ways::default();
    let hash = "ab".repeat(20);
    let magnet = format!("Magnet:?xt=urn:btih:{hash}");
    for (link, way) in [(URL, Way::Url), (&magnet, Way::Magnet)] {
        assert_eq!(
            refusal(world.link(link, &choices).await),
            Error::NotForToken(way)
        );
    }
    let result = world.torrent(&film("Film"), &choices).await;
    let error = refusal(result);
    assert_eq!(error, Error::NotForToken(Way::Torrent));
    assert_eq!((error.status(), error.code()), (403, "source_not_allowed"));
    assert_eq!(error.to_string(), "The token may not add torrent files");
}

#[tokio::test(flavor = "multi_thread")]
async fn proxies() {
    let Some(world) = World::new().await else {
        return;
    };
    let profile = Profile {
        id: "p1".to_owned(),
        name: "One".to_owned(),
        kind: ProxyKind::Http,
        host: "proxy.example".to_owned(),
        port: 8080,
        user: String::new(),
        password: String::new(),
        sites: String::new(),
        no_proxy: String::new(),
        for_users: false,
    };
    world.net.set_proxies(Proxies {
        profiles: vec![profile],
        required_for_users: true,
        ..Proxies::default()
    });
    let with = |proxy: &str, choices: Choices| Choices {
        proxy: proxy.to_owned(),
        ..choices
    };
    let problem = async |choices: &Choices| refusal(world.link(URL, choices).await);
    let gone = problem(&with("p9", admin())).await;
    assert_eq!(gone, Error::Proxy(ProxyProblem::Gone));
    let theirs = problem(&with("p1", user("bob"))).await;
    assert_eq!(theirs, Error::Proxy(ProxyProblem::NotAllowed));
    let none = problem(&user("bob")).await;
    assert_eq!(none, Error::Proxy(ProxyProblem::Required));
    for (number, (choice, kept)) in [("auto", ""), ("none", "none"), ("p1", "p1")]
        .iter()
        .enumerate()
    {
        let link = format!("https://files.example/{number}");
        let added = world.link(&link, &with(choice, admin())).await.unwrap();
        assert_eq!(world.task(&added.id).options.proxy, *kept);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_hoster() {
    let Some(world) = World::new().await else {
        return;
    };
    let link = |number: usize| format!("https://shelf.example/f/{number}");
    let choose = |mode: &str, id: &str| Choices {
        account: AccountChoice {
            mode: mode.to_owned(),
            id: id.to_owned(),
            ..AccountChoice::default()
        },
        proxy: "auto".to_owned(),
        ..user("bob")
    };
    world
        .links
        .says(Ok(Some(found("https://cdn.example/x", "film.mkv", 7))));
    let added = world.link(&link(1), &choose("id", "a1")).await.unwrap();
    assert_eq!(added.name, "film.mkv");
    assert_eq!(
        world.task(&added.id).options.direct,
        "https://cdn.example/x"
    );
    let asked = world.links.asked.lock().unwrap().remove(0);
    assert_eq!(
        (&*asked.url, &*asked.owner, asked.admin),
        (&*link(1), "bob", false)
    );
    assert_eq!((&*asked.proxy, asked.account.as_deref()), ("", Some("a1")));

    // It leads to itself, or nowhere: a download like any other
    for (number, answer) in [Some(found(&link(2), "x", 7)), Some(found("", "x", 7)), None]
        .into_iter()
        .enumerate()
    {
        world.links.says(Ok(answer));
        let link = if number == 0 {
            link(2)
        } else {
            link(number + 10)
        };
        let added = world.link(&link, &choose("none", "a1")).await.unwrap();
        let task = world.task(&added.id);
        assert_eq!((&*task.options.hoster, task.size), ("", 0));
        assert_eq!(world.links.asked.lock().unwrap().remove(0).account, None);
    }

    let problem = Error::Other("The account was refused".to_owned());
    world.links.says(Err(problem.clone()));
    assert_eq!(refusal(world.link(&link(3), &admin()).await), problem);
    assert_eq!(world.snapshot().tasks().len(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_torrent() {
    let Some(world) = World::new().await else {
        return;
    };
    let content = torrent(
        "Film",
        &[("a.mkv", 900 << 20), ("b.txt", 3)],
        TRACKER,
        false,
    );
    let added = world.torrent(&content, &user("bob")).await.unwrap();
    assert_eq!((&*added.id, &*added.name), (&*hash_of(&content), "Film"));
    let task = world.task(&added.id);
    assert_eq!((task.kind, &*task.owner), (Kind::Bt, "bob"));
    assert!(
        task.work_dir
            .ends_with(&format!("@DownloadCenterTemp/{}", added.id))
    );
    assert_eq!(world.torrent_file(&added.id), content);
    let files = world.handle.files(&added.id).await.unwrap();
    assert_eq!(
        files.iter().map(|file| file.priority).collect::<Vec<_>>(),
        [7, 4]
    );
}

/// Somebody else's torrent file with a tracker of one's own must not take the
/// place of the file it is about.
#[tokio::test(flavor = "multi_thread")]
async fn a_torrent_somebody_has() {
    let Some(world) = World::new().await else {
        return;
    };
    let content = film("Film");
    let added = world.torrent(&content, &user("bob")).await.unwrap();
    let evil = "https://evil.example/announce";
    let changed = torrent("Film", &[("Film", 5 << 20)], evil, false);
    assert_eq!(hash_of(&changed), added.id);
    let mut other = program();
    other.who.owner = "alice".to_owned();
    other.who.admin = false;
    let refused = world.torrent(&changed, &other).await.unwrap_err();
    assert_eq!((refused.error, refused.task), (Error::OtherOwner, None));
    let link = format!("magnet:?xt=urn:btih:{}&tr={evil}", added.id);
    assert_eq!(refusal(world.link(&link, &other).await), Error::OtherOwner);
    assert_eq!(world.torrent_file(&added.id), content);
    assert!(world.task(&added.id).options.trackers.is_empty());

    // One's own gets the trackers, and keeps its file
    let merged = world.torrent(&changed, &user("bob")).await.unwrap();
    assert!(merged.merged && merged.id == added.id);
    assert_eq!(world.task(&added.id).options.trackers, [evil]);
    assert_eq!(world.torrent_file(&added.id), content);
}

/// The task may have no guard: what a program brings must not lead inside.
#[tokio::test(flavor = "multi_thread")]
async fn trackers_from_a_program() {
    let Some(world) = World::new().await else {
        return;
    };
    let content = film("Film");
    let added = world.torrent(&content, &admin()).await.unwrap();
    let link = format!(
        "magnet:?xt=urn:btih:{}&tr=http://127.0.0.1:8080/a&tr=http://inside.example/a\
         &tr=http://192.168.1.9/a&tr=http://files.example/b",
        added.id
    );
    world.link(&link, &program()).await.unwrap();
    let kept = ["http://192.168.1.9/a", "http://files.example/b"];
    assert_eq!(world.task(&added.id).options.trackers, kept);
    world.link(&link, &admin()).await.unwrap();
    assert_eq!(world.task(&added.id).options.trackers.len(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn private_torrents_stay_as_they_are() {
    let Some(world) = World::with(|settings| settings.torrent.public_trackers = true).await else {
        return;
    };
    *world.public.lock().unwrap() = vec!["udp://public.example:80".to_owned()];
    let content = torrent("Film", &[("Film", 9)], TRACKER, true);
    let added = world.torrent(&content, &admin()).await.unwrap();
    assert!(world.task(&added.id).options.public_trackers.is_empty());
    for _ in 0..2 {
        let refused = world.torrent(&content, &admin()).await.unwrap_err();
        assert_eq!(refused.error, Error::Duplicate);
        assert_eq!(refused.task.unwrap().0, added.id);
    }
    let link = format!("magnet:?xt=urn:btih:{}&tr=http://files.example/", added.id);
    assert_eq!(refusal(world.link(&link, &admin()).await), Error::Duplicate);

    let open = world.torrent(&film("Other"), &admin()).await.unwrap();
    let options = &world.task(&open.id).options;
    assert_eq!(options.public_trackers, ["udp://public.example:80"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_magnet() {
    let Some(world) = World::new().await else {
        return;
    };
    let hash = "ab".repeat(20);
    let link = format!(
        "  magnet:?xt=urn:btih:{}&dn=Film&tr={TRACKER}",
        hash.to_uppercase()
    );
    let added = world.link(&link, &user("bob")).await.unwrap();
    assert_eq!((&*added.id, &*added.name), (&*hash, "Film"));
    let task = world.task(&hash);
    assert_eq!(
        (&task.state, &*task.source),
        (&State::Metadata, link.trim())
    );
    // The files are not known, but the trackers are
    let more = format!("magnet:?xt=urn:btih:{hash}&tr=http://files.example/2");
    let merged = world.link(&more, &user("bob")).await.unwrap();
    assert!(merged.merged);
    assert_eq!(
        world.task(&hash).options.trackers,
        ["http://files.example/2"]
    );
}

/// The files were looked up in the add window: the task has them from the
/// start.
#[tokio::test(flavor = "multi_thread")]
async fn a_magnet_whose_files_are_known() {
    let Some(world) = World::new().await else {
        return;
    };
    let content = torrent("Film", &[("a", 1), ("b", 2)], TRACKER, false);
    let hash = hash_of(&content);
    let link = format!("magnet:?xt=urn:btih:{hash}&dn=Other&tr=http://files.example/2");
    let bob = Choices {
        files: Some(vec![1]),
        ..user("bob")
    };
    let first = world.adder.look_up(&link, &bob.who).await.unwrap();
    assert!(first.torrent.is_none());
    world
        .prober
        .state()
        .known
        .insert(hash.clone(), content.clone());
    let found = loop {
        let looked = world.adder.look_up(&link, &bob.who).await.unwrap();
        if let Some(torrent) = looked.torrent {
            break torrent;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(found.name(), "Film");
    let magnets_only = {
        let mut choices = bob;
        choices.who.ways.torrents = false;
        choices
    };
    world.link(&link, &magnets_only).await.unwrap();
    let task = world.task(&hash);
    assert_eq!((&*task.name, &task.state), ("Film", &State::Queued));
    assert_eq!((&task.source, &task.options.magnet), (&link, &link));
    assert_eq!(task.options.select, [1]);
    assert_eq!(task.options.trackers, ["http://files.example/2"]);
    assert_eq!(world.torrent_file(&hash), content);
}

#[tokio::test(flavor = "multi_thread")]
async fn looking_up_a_magnet_of_the_list() {
    let Some(world) = World::new().await else {
        return;
    };
    let hash = "ab".repeat(20);
    let link = format!("magnet:?xt=urn:btih:{hash}");
    world.link(&link, &user("bob")).await.unwrap();
    // The task looks for the files itself: the engine has a torrent once
    let looked = world.adder.look_up(&link, &user("bob").who).await.unwrap();
    assert!(looked.torrent.is_none());
    assert_eq!(looked.info_hash, hash);
    let other = world.adder.look_up(&link, &user("alice").who).await;
    assert_eq!(other.unwrap_err(), Error::OtherOwner);
    assert!(world.prober.state().asked.is_empty());

    let content = film("Film");
    let added = world.torrent(&content, &user("bob")).await.unwrap();
    let link = format!("magnet:?xt=urn:btih:{}", added.id);
    let looked = world.adder.look_up(&link, &user("bob").who).await.unwrap();
    assert_eq!(looked.torrent.unwrap().data(), content);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_ends_the_lookup() {
    let Some(world) = World::new().await else {
        return;
    };
    let hash = "ab".repeat(20);
    let link = format!("magnet:?xt=urn:btih:{hash}");
    world
        .adder
        .look_up(&link, &user("alice").who)
        .await
        .unwrap();
    world.adder.end_look_up(&link, &user("bob").who);
    assert!(world.prober.state().ended.is_empty(), "it is not bob's");
    world.link(&link, &user("bob")).await.unwrap();
    assert_eq!(world.prober.state().ended, [&*hash]);
}

fn source_of(task: &str, who: Choices) -> Choices {
    Choices {
        content_of: task.to_owned(),
        ..who
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn another_source_of_the_same_content() {
    let Some(world) = World::new().await else {
        return;
    };
    let files = [("Film", 5 << 20)];
    let first = world.torrent(&film("Film"), &user("bob")).await.unwrap();
    // The same file, cut into pieces in another way
    let again = String::from_utf8(film("Film")).unwrap();
    let again = again.replace("i1048576e", "i2097152e").into_bytes();
    let into_first = |who| source_of(&first.id, who);
    let result = world.torrent(&again, &into_first(user("alice"))).await;
    assert_eq!(refusal(result), Error::NotOwner);
    let missing = source_of(&"cd".repeat(20), user("bob"));
    assert_eq!(
        refusal(world.torrent(&again, &missing).await),
        Error::NotFound
    );
    let other = torrent("Film", &[("Film", 6 << 20)], TRACKER, false);
    let result = world.torrent(&other, &into_first(user("bob"))).await;
    assert_eq!(refusal(result), Error::OtherFiles);
    let private = torrent("Film", &files, TRACKER, true);
    let result = world.torrent(&private, &into_first(user("bob"))).await;
    assert_eq!(refusal(result), Error::Private);

    let merged = world
        .torrent(&again, &into_first(user("bob")))
        .await
        .unwrap();
    assert_eq!((merged.id, merged.merged), (first.id.clone(), true));
    assert_eq!(world.snapshot().tasks().len(), 1);
    assert_eq!(world.torrent_file(&hash_of(&again)), again);
    // Once more is no mistake, but the torrent of the task itself is
    let known = world.torrent(&again, &into_first(user("bob"))).await;
    let known = known.unwrap();
    assert_eq!((known.id, known.merged), (first.id.clone(), true));
    let own = world.torrent(&film("Film"), &into_first(user("bob"))).await;
    assert_eq!(refusal(own), Error::Duplicate);
    // It belongs to that task now
    let result = world.torrent(&again, &user("alice")).await;
    assert_eq!(refusal(result), Error::OtherOwner);
    let refused = world.torrent(&again, &user("bob")).await.unwrap_err();
    assert_eq!(
        (refused.error, refused.task.unwrap().0),
        (Error::Duplicate, first.id)
    );
}

/// A torrent that is somebody's task never becomes another one's source.
#[tokio::test(flavor = "multi_thread")]
async fn the_source_of_another_task() {
    let Some(world) = World::new().await else {
        return;
    };
    let theirs = film("Film");
    let victim = world.torrent(&theirs, &user("bob")).await.unwrap();
    let mine = String::from_utf8(film("Film")).unwrap();
    let mine = mine.replace("i1048576e", "i2097152e").into_bytes();
    let own = world.torrent(&mine, &user("alice")).await.unwrap();
    let evil = torrent("Film", &[("Film", 5 << 20)], "https://evil.example/", false);
    let choices = source_of(&own.id, user("alice"));
    let result = world.torrent(&evil, &choices).await;
    assert_eq!(refusal(result), Error::OtherOwner);
    assert_eq!(world.torrent_file(&victim.id), theirs);
    let everything = source_of(&own.id, admin());
    let refused = world.torrent(&evil, &everything).await.unwrap_err();
    assert_eq!(
        (refused.error, refused.task.unwrap().0),
        (Error::Duplicate, victim.id)
    );
}

/// Two accounts add the same at the same moment: one of them gets it, and it is
/// their file.
#[tokio::test(flavor = "multi_thread")]
async fn at_the_same_moment() {
    let Some(world) = World::new().await else {
        return;
    };
    for number in 0..20 {
        let name = format!("Film {number}");
        let of = |who: &str| {
            let tracker = format!("https://{who}.example/");
            torrent(&name, &[(&name, 5 << 20)], &tracker, false)
        };
        let (bob, alice) = (user("bob"), user("alice"));
        let (his, hers) = (of("bob"), of("alice"));
        let (a, b) = tokio::join!(world.torrent(&his, &bob), world.torrent(&hers, &alice));
        let (added, refused) = match (a, b) {
            (Ok(added), Err(refused)) | (Err(refused), Ok(added)) => (added, refused),
            other => panic!("{other:?}"),
        };
        assert_eq!(refused.error, Error::OtherOwner);
        let owner = world.task(&added.id).owner.clone();
        assert_eq!(world.torrent_file(&added.id), of(&owner), "{owner} has it");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_add_window_says() {
    let Some(world) = World::new().await else {
        return;
    };
    let content = film("Film");
    let added = world.torrent(&content, &user("bob")).await.unwrap();
    world.link(URL, &user("bob")).await.unwrap();
    fs::write(world.nas.home("bob").join("there.iso"), "x").unwrap();
    fs::write(world.nas.home("bob").join("Size"), "123").unwrap();
    let same = String::from_utf8(content.clone()).unwrap();
    let same = same.replace("i1048576e", "i2097152e").into_bytes();
    let look = async |asked: Asked, who: &Who, folder: Option<&str>| {
        let mut checked = world.adder.check(vec![asked], who, folder).await.unwrap();
        checked.remove(0)
    };
    let link = |link: &str| Asked::Link(link.to_owned());
    let file = |content: &[u8]| Asked::File("up.torrent".to_owned(), content.to_vec());
    let bob = user("bob").who;
    let alice = user("alice").who;

    let checked = look(file(&content), &bob, Some("")).await;
    assert_eq!((checked.kind, checked.status), ("torrent", "same_torrent"));
    assert_eq!(
        (&*checked.source, &checked.task_id),
        ("up.torrent", &added.id)
    );
    assert_eq!((&*checked.task_name, &*checked.name), ("Film", "Film"));
    let checked = look(file(&content), &alice, Some("")).await;
    assert_eq!(
        (checked.status, &*checked.task_id, &*checked.task_name),
        ("in_list", "", "")
    );
    let checked = look(link(URL), &bob, Some("")).await;
    assert_eq!(
        (checked.kind, checked.status, &*checked.task_name),
        ("url", "in_list", "a.iso")
    );
    let magnet = format!("magnet:?xt=urn:btih:{}", added.id);
    assert_eq!(
        look(link(&magnet), &bob, Some("")).await.status,
        "same_torrent"
    );

    let checked = look(file(&same), &bob, Some("")).await;
    assert_eq!(
        (checked.status, &checked.task_id),
        ("same_content", &added.id)
    );
    assert_eq!(checked.task_name, "", "as in 1.5.1");
    assert_eq!(look(file(&same), &alice, Some("")).await.status, "new");

    let there = "https://files.example/there.iso";
    assert_eq!(look(link(there), &bob, Some("")).await.status, "downloaded");
    assert_eq!(look(link(there), &alice, Some("")).await.status, "new");
    assert_eq!(
        look(link(there), &bob, None).await.status,
        "new",
        "nobody may look there"
    );
    for (size, status) in [(3, "downloaded"), (4, "new")] {
        let content = torrent("Size", &[("Size", size)], TRACKER, false);
        assert_eq!(look(file(&content), &bob, Some("")).await.status, status);
    }
    // The host stands in for a name that is missing, whatever it is
    for odd in ["http://..", "http://.", "http://a/%2F..", ""] {
        assert_eq!(look(link(odd), &bob, Some("")).await.status, "new", "{odd}");
    }
    let checked = look(link("https://shelf.example/f/1"), &bob, Some("")).await;
    assert_eq!((&*checked.hoster, &*checked.name), ("shelf", "1"));
    let private = torrent("Secret", &[("Secret", 4)], TRACKER, true);
    let checked = look(file(&private), &bob, Some("")).await;
    let json = serde_json::to_string(&checked).unwrap();
    let expected =
        r#"{"source":"up.torrent","kind":"torrent","status":"new","name":"Secret","private":true}"#;
    assert_eq!(json, expected);
}

/// What the page asks the user about before an agent may add it.
#[tokio::test(flavor = "multi_thread")]
async fn links_that_lead_inside() {
    let bt_proxy = |settings: &mut crate::settings::Settings| {
        settings.proxy.profiles.push(crate::settings::ProxyProfile {
            id: "p1".to_owned(),
            kind: "socks5".to_owned(),
            host: "proxy.example".to_owned(),
            port: 1080,
            remote_dns: true,
            ..Default::default()
        });
        settings.proxy.bt = "p1".to_owned();
        settings.proxy.apply_trackers = true;
        settings.proxy.apply_peers = false;
    };
    let (Some(world), Some(proxied)) = (World::new().await, World::with(bt_proxy).await) else {
        return;
    };
    let ask = async |world: &World, links: &[&str]| {
        let asked = links.iter().map(|link| Asked::Link((*link).to_owned()));
        let who = admin().who;
        let mut checked = world
            .adder
            .check(asked.collect(), &who, None)
            .await
            .unwrap();
        assert!(checked.iter().all(|checked| !checked.internal), "not asked");
        world.adder.mark_internal(&mut checked, &who).await;
        let inside = checked.iter().map(|checked| checked.internal);
        inside.collect::<Vec<_>>()
    };
    let magnet = |rest: &str| format!("magnet:?xt=urn:btih:{}{rest}", "a".repeat(40));
    let thunder = "thunder://QUFodHRwOi8vaW5zaWRlLmV4YW1wbGUvYVpa";
    let urls = [
        ("https://files.example/a", false),
        ("https://inside.example/a", true),
        ("ftp://u:p@INSIDE.example:2121/a", true),
        ("http://192.168.1.5/a", true),
        ("http://0x7f.1/a", true),
        ("https://gone.example/a", false),
        (thunder, true),
        ("nonsense", false),
        ("", false),
    ];
    let links = urls.map(|(link, _)| link);
    assert_eq!(ask(&world, &links).await, urls.map(|(_, inside)| inside));

    let magnets = [
        (magnet(""), false, false),
        (
            magnet("&tr=udp://files.example:1/a&ws=http://files.example/"),
            false,
            false,
        ),
        // The proxy looks up the trackers
        (
            magnet("&tr=udp://files.example:1/a&tr=udp://inside.example:1/a"),
            true,
            false,
        ),
        (magnet("&tr=http%3A%2F%2F10.0.0.1%2Fa"), true, true),
        (magnet("&tr=http%3A%2F%2Flocalhost%2Fa"), true, true),
        (magnet("&ws=http://inside.example/"), true, true),
        (magnet("&x.pe=192.168.1.5:6881"), true, true),
        (magnet("&x.pe=93.184.215.14:6881"), false, false),
    ];
    let links = magnets.each_ref().map(|(link, ..)| &**link);
    assert_eq!(ask(&world, &links).await, magnets.each_ref().map(|m| m.1));
    assert_eq!(ask(&proxied, &links).await, magnets.each_ref().map(|m| m.2));

    // The proxy of downloads looks up the names too
    world.net.set_proxies(Proxies {
        profiles: vec![Profile {
            id: "p1".to_owned(),
            name: String::new(),
            kind: ProxyKind::Socks5RemoteDns,
            host: "proxy.example".to_owned(),
            port: 1080,
            user: String::new(),
            password: String::new(),
            sites: String::new(),
            no_proxy: String::new(),
            for_users: false,
        }],
        default: "p1".to_owned(),
        ..Proxies::default()
    });
    let links = ["http://inside.example/a", "http://192.168.1.5/a"];
    assert_eq!(ask(&world, &links).await, [false, true]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_space_that_is_free() {
    let Some(world) = World::new().await else {
        return;
    };
    let free = async |who: &Who, folder: &str, move_to: Option<&str>| {
        let free = world.adder.free_space(who, folder, move_to).await.unwrap();
        free.unwrap()
    };
    let admin = admin().who;
    let large = free(&admin, "", None).await;
    let small = free(&admin, "USB", None).await;
    assert!(small <= 2 << 20 && small < large, "{small} {large}");
    // Where the data ends up counts
    assert_eq!(free(&admin, "", Some("USB")).await, small);
    assert_eq!(free(&admin, "USB", Some("")).await, small);
    assert!(free(&admin, "Nowhere", None).await > small);
    assert!(free(&user("bob").who, "USB", Some("USB")).await > small);
}
