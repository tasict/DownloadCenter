//! The data of torrents: how it is handed over, and how what is there already is
//! taken over.

use dcd_engine::{Command as Asked, State as EngineState, Status};
use dcd_store::FileRow;

use super::driver::{
    BACK, DOWNLOAD, GONE, HASH, One, WORK, active, caps, failed, handed, pause, resume, seeding,
};
use crate::error::Error;
use crate::state::{Kind, Link, Ticket};
use crate::step::{
    Action, Command, Event, Job, NotHandedOver, Outcome, Save, TakenOver, Tidy, Unprepared,
};
use crate::task::Task;

const FAR: &str = "/share/B/@DownloadCenterTemp/1111111111111111111111111111111111111111";

fn downloading() -> One {
    let mut one = One::new(Kind::Bt);
    one.engine = Some(caps());
    one.enter();
    one.run();
    one.confirm();
    one.report(active(100, 10));
    one.events();
    one
}

/// Complete, and being handed over.
fn giving() -> (One, Ticket) {
    let mut one = downloading();
    one.report(seeding());
    let (ticket, job) = one.job();
    assert_eq!(job, Job::HandOver { was_begun: false });
    assert_eq!((one.state(), one.save), ("moving", Save::First));
    (one, ticket)
}

fn arrived() -> Outcome {
    Outcome::HandedOver(Ok(handed("movie (1)")))
}

/// The engine hears where its folder is now.
fn hears(one: &mut One) {
    assert_eq!(one.confirm(), [Asked::SetPath(format!("{WORK}.seed"))]);
}

fn over() -> Status {
    Status {
        state: EngineState::Complete,
        ..seeding()
    }
}

fn tidied(one: &mut One) -> Vec<Tidy> {
    let tidies = one.open.extract_if(.., |a| matches!(a, Action::Tidy(_)));
    let tidy = |action| match action {
        Action::Tidy(tidy) => tidy,
        other => panic!("{other:?}"),
    };
    tidies.map(tidy).collect()
}

fn both() -> [Tidy; 2] {
    let temp = |folder: String| Tidy::LeaveTemp(folder);
    [temp(format!("{WORK}.seed")), temp(WORK.to_owned())]
}

/// Two files, of 60 and 40 bytes, or only the first.
fn choose(second: bool) -> Command {
    let file = |index: i64, size| FileRow {
        index,
        size,
        path: format!("movie/{index}"),
        done: 0,
        priority: 1,
    };
    Command::SetFiles {
        priorities: [(0, 1), (1, i64::from(second))].into(),
        files: [file(0, 60), file(1, 40)].into(),
    }
}

#[test]
fn a_torrent_is_handed_over_while_it_seeds() {
    let (mut one, ticket) = giving();
    // As versions before 2.0 store it, which go on from there
    let row = one.task.row();
    assert_eq!((&*row.state, &*row.data_path), ("moving", ""));
    assert_eq!(one.task.options.move_dst, DOWNLOAD);
    assert_ne!(one.task.options.move_at, 0);
    assert_eq!(
        one.command(Command::Remove { delete_data: false }),
        Err(Error::Moving)
    );
    one.report(seeding());
    assert!(!one.has_job() && one.requests().is_empty());

    one.done(ticket, arrived());
    assert_eq!((one.state(), one.save), ("seeding", Save::First));
    assert_eq!(one.task.data_path, format!("{DOWNLOAD}/movie (1)"));
    assert_eq!(one.task.options.root, "movie (1)");
    assert_eq!(one.task.options.move_dst, "");
    assert_eq!(one.task.options.move_at, 0);
    assert_eq!(one.events(), "task.completed");
    assert_eq!(one.logged("Files moved"), 1);
    hears(&mut one);
    one.report(seeding());
    assert!(!one.has_job());

    one.report(over());
    assert_eq!(one.events(), "task.seeding_finished");
    assert_eq!(tidied(&mut one), []);
    assert_eq!(one.confirm(), [GONE]);
    assert_eq!((one.state(), tidied(&mut one)), ("done", both().to_vec()));
    assert!(!one.has_job());
}

/// An engine that is back does what it owes before anything is known of it.
#[test]
fn a_private_folder_goes_though_the_engine_was_away() {
    let (mut one, ticket) = giving();
    one.done(ticket, arrived());
    hears(&mut one);
    one.report(over());
    let [(ticket, Asked::Remove { .. })] = one.requests()[..] else {
        panic!("it is not removed");
    };
    one.hear(Event::Down);
    one.engine = None;
    one.done(ticket, Outcome::Engine(Ok(true)));
    assert_eq!((one.state(), tidied(&mut one)), ("done", both().to_vec()));
}

#[test]
fn what_the_engine_says_meanwhile_is_not_lost() {
    let (mut one, ticket) = giving();
    one.report(over());
    assert_eq!((one.state(), &*one.events()), ("moving", ""));
    assert!(one.requests().is_empty());
    one.done(ticket, arrived());
    assert_eq!(one.events(), "task.completed,task.seeding_finished");
    assert_eq!(one.confirm(), [GONE]);
    assert_eq!(one.state(), "done");

    let (mut one, ticket) = giving();
    one.report(failed("9", "disk full"));
    assert_eq!(one.state(), "moving");
    one.done(ticket, arrived());
    assert_eq!(one.events(), "task.completed,task.failed");
    assert_eq!(one.state(), "error");
    assert!(!one.task.data_path.is_empty());
}

#[test]
fn a_task_that_leaves_when_it_is_complete() {
    for ends in [false, true] {
        let mut one = downloading();
        one.task.auto_remove = crate::task::AutoRemove::Completed;
        one.report(seeding());
        let (ticket, _) = one.job();
        if ends {
            one.report(over());
        }
        one.wait(300);
        assert_eq!(one.state(), "moving");
        one.done(ticket, arrived());
        one.wait(300);
        one.confirm();
        let events = match ends {
            true => "task.completed,task.seeding_finished,task.removed",
            false => "task.completed,task.removed",
        };
        assert_eq!(one.events(), events);
    }
}

#[test]
fn it_goes_on_without_its_engine() {
    let (mut one, ticket) = giving();
    one.engine = None;
    one.hear(Event::Down);
    assert_eq!(one.state(), "moving");
    // It comes back, and does not have it any more
    one.engine = Some(caps());
    one.hear(Event::Up(None));
    assert_eq!(one.task.link, Link::Out);
    assert!(!one.has_job(), "{:?}", one.open);
    one.done(ticket, arrived());
    assert_eq!(one.state(), "seeding");
    let (_, job) = one.job();
    assert_eq!(job, Job::Prepare);
}

#[test]
fn a_hand_over_that_fails_is_tried_again() {
    let (mut one, ticket) = giving();
    let why = NotHandedOver::Failed("no space left on device".to_owned());
    one.done(ticket, Outcome::HandedOver(Err(why)));
    assert_eq!((one.state(), &*one.events()), ("error", "task.failed"));
    assert_eq!(one.logged("Error: Failed to move files: no space"), 1);
    assert_eq!(one.task.row().error_code, "move");
    assert_eq!(one.task.options.move_at, 0);
    assert_eq!(one.confirm(), [BACK]);
    // Which checks the data as well
    one.command(Command::Retry).unwrap();
    assert!(one.task.options.check);
    one.enter();
    one.run();
    one.confirm();
    one.report(seeding());
    assert_eq!(one.job().1, Job::HandOver { was_begun: false });
}

/// The daemon ends in the middle: the next one asks for it again.
#[test]
fn a_hand_over_that_was_cut_off_goes_on() {
    let (before, _) = giving();
    let mut one = One::new(Kind::Bt);
    one.engine = Some(caps());
    one.task = Task::from_row(before.task.row(), None);
    assert_eq!(one.state(), "moving");
    one.hear(Event::Up(None));
    one.enter();
    // It looks at the data before it says anything about it
    one.report(Status {
        verifying: true,
        ..active(100, 100)
    });
    assert_eq!(one.state(), "checking");
    one.run();
    one.report(seeding());
    let (ticket, job) = one.job();
    assert_eq!(job, Job::HandOver { was_begun: true });
    one.done(ticket, arrived());
    assert_eq!((one.state(), &*one.events()), ("seeding", "task.completed"));
}

#[test]
fn data_goes_to_another_volume_first() {
    let (mut one, ticket) = giving();
    one.done(ticket, Outcome::HandedOver(Err(NotHandedOver::OtherVolume)));
    assert_eq!(one.state(), "moving");
    assert_eq!(one.confirm(), [BACK]);
    let (ticket, job) = one.job();
    assert_eq!(job, Job::Prepare);
    let mut places = one.task.places();
    (places.work_dir, places.check) = (FAR.to_owned(), true);
    one.done(ticket, Outcome::Prepared(Ok(places)));
    assert_eq!(one.save, Save::First);
    // Not before the new place is stored, which is what First means
    assert_eq!(tidied(&mut one), [Tidy::LeaveTemp(WORK.to_owned())]);
    let (ticket, job) = one.job();
    assert_eq!(job, Job::Add);
    let joined = one.joined();
    one.done(ticket, Outcome::Added(Ok(joined)));
    // It is checked there once, which takes a slot
    one.report(active(100, 0));
    assert_eq!(one.state(), "downloading");
    one.run();
    one.confirm();
    one.report(seeding());
    let (ticket, job) = one.job();
    assert!(matches!(job, Job::HandOver { .. }));
    one.done(ticket, arrived());
    assert_eq!((one.state(), &*one.events()), ("seeding", "task.completed"));
}

#[test]
fn a_volume_without_room() {
    let (mut one, ticket) = giving();
    one.done(ticket, Outcome::HandedOver(Err(NotHandedOver::OtherVolume)));
    one.confirm();
    let (ticket, _) = one.job();
    let why = Unprepared::Other("no space left on device".to_owned());
    one.done(ticket, Outcome::Prepared(Err(why)));
    assert_eq!((one.state(), &*one.events()), ("error", "task.failed"));
    assert_eq!(one.logged("Error: Failed to move files: no space"), 1);
    assert_eq!(one.task.work_dir, WORK);
    one.command(Command::Retry).unwrap();
    assert_eq!(one.job().1, Job::Prepare);
}

#[test]
fn files_that_are_chosen_later_follow() {
    let mut one = downloading();
    one.command(choose(false)).unwrap();
    one.confirm();
    one.report(Status {
        total: 60,
        completed: 60,
        ..seeding()
    });
    let (ticket, _) = one.job();
    // While the others are on their way
    one.command(choose(true)).unwrap();
    one.confirm();
    one.report(active(100, 70));
    one.done(ticket, arrived());
    hears(&mut one);
    assert_eq!(
        (one.state(), &*one.events()),
        ("downloading", "task.completed")
    );
    let handed = one.task.data_path.clone();
    one.report(active(100, 80));
    assert!(!one.has_job());

    one.report(seeding());
    let (ticket, job) = one.job();
    assert_eq!(job, Job::HandOver { was_begun: false });
    assert_eq!(one.state(), "downloading");
    one.report(seeding());
    assert!(!one.has_job(), "only once");
    one.done(ticket, arrived());
    hears(&mut one);
    assert_eq!((one.state(), &*one.events()), ("seeding", "task.completed"));
    assert_eq!(one.task.data_path, handed);

    // And once more when it seeds; it cannot be done this time
    one.command(choose(false)).unwrap();
    one.confirm();
    one.command(choose(true)).unwrap();
    one.confirm();
    assert_eq!(one.state(), "downloading");
    one.report(over());
    let (ticket, _) = one.job();
    let why = NotHandedOver::Failed("read-only file system".to_owned());
    one.done(ticket, Outcome::HandedOver(Err(why)));
    assert_eq!(one.logged("Error: Failed to move files: read-only"), 1);
    assert_eq!((one.state(), &*one.events()), ("error", "task.failed"));
    assert_eq!(one.confirm(), [BACK]);
    // It is not lost with the end of the seeding, also not after a restart
    let mut one = One {
        task: Task::from_row(one.task.row(), None),
        ..one
    };
    one.hear(Event::Up(None));
    one.command(Command::Retry).unwrap();
    one.enter();
    one.run();
    one.confirm();
    one.report(over());
    let (ticket, _) = one.job();
    one.done(ticket, arrived());
    assert_eq!(one.events(), "task.seeding_finished");
    assert_eq!(one.confirm(), [GONE]);
    assert_eq!(one.state(), "done");
}

/// The outcome comes when the task is on its way out, where nobody has a use
/// for it, and then the task comes back.
#[test]
fn a_task_that_is_brought_back_does_not_wait_for_an_old_hand_over() {
    let (mut one, ticket) = giving();
    one.done(ticket, arrived());
    one.command(choose(false)).unwrap();
    one.command(choose(true)).unwrap();
    one.confirm();
    one.report(active(100, 80));
    one.report(seeding());
    let (ticket, _) = one.job();
    one.events();

    one.command(Command::Remove { delete_data: false }).unwrap();
    one.done(ticket, arrived());
    assert_eq!(one.confirm(), [GONE]);
    let (ticket, job) = one.job();
    assert_eq!(job, Job::CleanUp);
    one.done(ticket, Outcome::CleanedUp);
    assert_eq!(one.events(), "task.removed");

    one.command(Command::Undo).unwrap();
    one.enter();
    one.run();
    one.confirm();
    one.report(seeding());
    let (ticket, job) = one.job();
    assert_eq!(job, Job::HandOver { was_begun: false });
    one.done(ticket, arrived());
    assert_eq!(one.state(), "seeding");
}

/// One that is paused is complete too, and what was chosen later must not wait
/// for ever.
#[test]
fn a_pause_does_not_lose_the_files_that_follow() {
    for starts_again in [false, true] {
        let (mut one, ticket) = giving();
        one.done(ticket, arrived());
        one.command(choose(false)).unwrap();
        one.command(choose(true)).unwrap();
        one.confirm();
        one.command(pause()).unwrap();
        one.confirm();
        one.report(Status {
            state: EngineState::Paused,
            ..seeding()
        });
        if starts_again {
            // In the middle of it
            one.job();
            one.task = Task::from_row(one.task.row(), None);
            one.hear(Event::Up(None));
        }
        one.command(resume()).unwrap();
        if starts_again {
            one.enter();
        }
        one.run();
        one.confirm();
        one.report(seeding());
        let (ticket, job) = one.job();
        assert!(matches!(job, Job::HandOver { .. }));
        // Paused while they are handed over
        one.command(pause()).unwrap();
        one.confirm();
        one.done(ticket, arrived());
        assert_eq!(one.state(), "paused");
        assert!(!one.task.row().options.contains("follows"));
        one.command(resume()).unwrap();
        one.run();
        one.confirm();
        one.report(seeding());
        assert!(!one.has_job());
        assert_eq!(one.state(), "seeding");
    }
}

fn looks(one: &mut One) -> Ticket {
    if !one.has_job() {
        one.hear(Event::Due);
    }
    let (ticket, job) = one.job();
    assert_eq!(job, Job::Prepare);
    let mut places = one.task.places();
    (places.work_dir, places.take_over) = (WORK.to_owned(), true);
    one.done(ticket, Outcome::Prepared(Ok(places)));
    let (ticket, job) = one.job();
    assert_eq!(job, Job::TakeOver);
    ticket
}

fn finds_something() -> One {
    let mut one = One::new(Kind::Bt);
    one.engine = Some(caps());
    one.task.options.adopt_from = DOWNLOAD.to_owned();
    one
}

#[test]
fn what_is_at_the_destination_is_taken_over() {
    let mut one = finds_something();
    let ticket = looks(&mut one);
    assert_eq!(one.logged("Checking the files already"), 1);
    // It takes no slot meanwhile, and does not wait for the engine
    assert!(!one.task.is_scheduled(super::NOW));
    one.engine = None;
    one.hear(Event::Down);
    one.engine = Some(caps());
    one.hear(Event::Up(None));
    assert!(!one.has_job());

    one.done(ticket, Outcome::TakenOver(Ok(TakenOver::New)));
    assert_eq!(one.save, Save::First);
    assert_eq!(one.logged("The files already in the destination"), 1);
    let options = &one.task.options;
    assert!(options.adopted && options.check && options.adopt_from.is_empty());
    assert_eq!(one.task.data_path, format!("{DOWNLOAD}/movie"));
    let (ticket, job) = one.job();
    assert_eq!(job, Job::Add);
    let joined = one.joined();
    one.done(ticket, Outcome::Added(Ok(joined)));
    assert!(!one.task.options.check);
    one.run();
    one.confirm();
    // What it lacked follows
    one.report(active(100, 90));
    assert_eq!(one.state(), "downloading");
    one.report(seeding());
    let (ticket, job) = one.job();
    assert!(matches!(job, Job::HandOver { .. }));
    one.done(ticket, arrived());
    assert_eq!(one.state(), "seeding");
    assert_eq!(one.events(), "task.started,task.completed");
}

#[test]
fn what_is_something_else_stays() {
    let mut one = finds_something();
    let ticket = looks(&mut one);
    one.done(ticket, Outcome::TakenOver(Err("it differs".to_owned())));
    assert!(one.task.in_temp() && one.task.options.adopt_from.is_empty());
    assert!(!one.task.options.adopted && !one.task.options.check);
    assert_eq!(one.job().1, Job::Add);
}

#[test]
fn nobody_waits_for_a_check_that_is_not_wanted() {
    let mut one = finds_something();
    let ticket = looks(&mut one);
    one.command(Command::Remove { delete_data: false }).unwrap();
    assert!(one.open.contains(&Action::Cancel(ticket)), "{:?}", one.open);
    one.done(ticket, Outcome::TakenOver(Ok(TakenOver::New)));
    assert!(one.task.in_temp() && !one.task.options.adopted);
    // Brought back, it looks again
    one.command(Command::Undo).unwrap();
    one.confirm();
    assert_eq!(one.task.options.adopt_from, DOWNLOAD);
    one.open
        .retain(|action| !matches!(action, Action::Cancel(_)));
    assert_eq!(one.job().1, Job::Prepare);
}

#[test]
fn a_torrent_with_nothing_to_seed_from() {
    let (mut one, ticket) = giving();
    one.done(ticket, arrived());
    one.events();
    let row = one.task.row();
    for (found, state) in [
        (Err("none of it is there".to_owned()), "done"),
        (Ok(TakenOver::Kept), "seeding"),
        (Ok(TakenOver::New), "seeding"),
    ] {
        let mut one = One::new(Kind::Bt);
        one.engine = Some(caps());
        one.task = Task::from_row(row.clone(), None);
        one.hear(Event::Up(None));
        let ticket = looks(&mut one);
        let is_new = found == Ok(TakenOver::New);
        one.done(ticket, Outcome::TakenOver(found));
        assert_eq!(one.state(), state);
        assert_eq!(one.task.data_path, format!("{DOWNLOAD}/movie (1)"));
        assert_eq!(one.task.options.root, "movie (1)");
        if state == "done" {
            assert_eq!(one.logged("Seeding ended: the data is in"), 1);
            assert_eq!(one.confirm(), [GONE]);
            continue;
        }
        assert_eq!(one.task.options.check, is_new);
        assert_eq!(one.job().1, Job::Add);
    }
    assert_eq!(row.hash, HASH);
}

/// The daemon ends while it gives the private folder what is there: the engine
/// has to look, whatever is found the next time.
#[test]
fn a_check_that_was_cut_off() {
    let (mut one, ticket) = giving();
    one.done(ticket, arrived());
    let row = one.task.row();
    let again = |row: &dcd_store::TaskRow| {
        let mut one = One::new(Kind::Bt);
        one.engine = Some(caps());
        one.task = Task::from_row(row.clone(), None);
        one.hear(Event::Up(None));
        let ticket = looks(&mut one);
        assert_eq!(one.save, Save::First);
        (one, ticket)
    };
    let (one, _) = again(&row);
    let (mut one, ticket) = again(&one.task.row());
    one.done(ticket, Outcome::TakenOver(Ok(TakenOver::Kept)));
    assert!(one.task.options.check);
}

/// The engine can have them before the others have arrived.
#[test]
fn files_that_were_faster_than_the_hand_over() {
    let first = || Status {
        total: 60,
        completed: 60,
        ..seeding()
    };
    let mut one = downloading();
    one.command(choose(false)).unwrap();
    one.confirm();
    one.report(first());
    let (ticket, _) = one.job();
    one.command(choose(true)).unwrap();
    one.confirm();
    one.report(seeding());
    one.done(ticket, arrived());
    assert_eq!(one.state(), "downloading");
    one.report(seeding());
    let (ticket, _) = one.job();
    // And the same while the late ones are on their way
    one.command(choose(false)).unwrap();
    one.command(choose(true)).unwrap();
    one.confirm();
    one.report(seeding());
    one.done(ticket, arrived());
    assert_eq!(one.state(), "downloading");
    one.report(seeding());
    let (ticket, _) = one.job();
    one.done(ticket, arrived());
    assert_eq!(one.state(), "seeding");
    one.report(seeding());
    assert!(!one.has_job());
}

/// The engine counts the upload from what it had saved, or from nothing. It is
/// counted once either way.
#[test]
fn an_upload_is_not_counted_twice() {
    for saved in [0, 40] {
        let (mut one, ticket) = giving();
        one.done(ticket, arrived());
        let uploads = |uploaded| Status {
            uploaded,
            ..seeding()
        };
        one.report(uploads(40));
        assert_eq!(one.task.up_total, 40);
        // The engine ends, and has nothing when it is back
        one.hear(Event::Down);
        one.hear(Event::Up(None));
        let ticket = one.prepare();
        let mut joined = one.joined();
        joined.added.uploaded = saved;
        one.done(ticket, Outcome::Added(Ok(joined)));
        one.report(uploads(saved + 5));
        assert_eq!((one.state(), one.task.up_total), ("seeding", 45));
    }
}
