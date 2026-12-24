//! The test program starts itself again: `an_engine` is a program that speaks a
//! small protocol, or does one of the things a program should not do.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream as Link;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

use rustix::process::{
    Pid, Signal, getpgid, getppid, kill_process, setpgid, test_kill_process_group,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::OwnedWriteHalf;
use tokio::sync::{Mutex, watch};
use tokio::time::{sleep, timeout};

use super::start::{Folder, filter_from, program_of};
use crate::supervisor::{Work, how_it_ended};
use crate::{
    Health, Patience, Program, Rules, Runs, Service, Sign, Supervisor, Unfit, Up, is_free,
};

/// For what has to happen some time, on a machine that may be busy.
const LONG: Duration = Duration::from_secs(30);
const ALWAYS: Runs = Runs::Always;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Says "ready 2", answers `?` with `!`, and ends on `q` or with the connection.
/// The rest is what else it does, some of it when it is asked the first time.
#[test]
#[ignore = "started by the others"]
fn an_engine() {
    let does = std::env::args().next_back().unwrap_or_default();
    let (what, number) = does.split_once(' ').unwrap_or((&does, "0"));
    let time = ms(number.parse().unwrap_or(0));
    let Ok(link) = dcd_sys::inherited(0) else {
        return;
    };
    let mut link = Link::from(link);
    if link.peer_addr().is_err() {
        return;
    }
    if what == "parent" {
        // Before it takes the filter, which does not let it. The connection
        // stays open in it
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", "tests::supervisor::a_sleeper", "--ignored"]);
        child.stdin(Stdio::from(std::os::fd::OwnedFd::from(
            link.try_clone().unwrap(),
        )));
        println!("child {}", child.spawn().unwrap().id());
    }
    let strayed = match what {
        "strays" => setpgid(None, getpgid(getppid()).ok()),
        _ => Ok(()),
    };
    let filter = filter_from(&mut link);
    if what == "gone" {
        return;
    }
    dcd_sys::filter_calls(&filter).unwrap();
    link.write_all(&0_i32.to_le_bytes()).unwrap();
    let sleeps = || std::thread::sleep(LONG * 4);
    if what == "strays" {
        // To the group of the tests, where the filter would not let it go
        println!("strays: {}", strayed.is_ok());
    }
    match what {
        "exits" => return,
        "mute" => sleeps(),
        "late" => std::thread::sleep(time),
        "talks" => link.write_all(b"what do you want?\n").unwrap(),
        _ => {}
    }
    let version = if what == "old" { 1 } else { 2 };
    link.write_all(format!("ready {version}\n").as_bytes())
        .unwrap();
    match what {
        "stuck" | "strays" => sleeps(),
        "crash" => std::process::exit(3),
        "works" => {
            let begun = Instant::now();
            while begun.elapsed() < time {
                std::hint::spin_loop();
            }
        }
        _ => {}
    }
    let mut byte = [0];
    while link.read_exact(&mut byte).is_ok() {
        match byte {
            [b'?'] if what == "parent" => std::process::exit(3),
            [b'?'] if what == "closes" => {
                link.shutdown(std::net::Shutdown::Both).unwrap();
                sleeps();
            }
            [b'?'] => link.write_all(b"!").unwrap(),
            _ => break,
        }
    }
    if what == "saves" {
        std::thread::sleep(time);
        println!("saved");
    }
}

#[test]
#[ignore = "started by the others"]
fn a_sleeper() {
    std::thread::sleep(LONG * 4);
}

/// The engine of these programs. `does` says what the program of each start
/// does, beginning with 0.
struct Engine {
    folder: Arc<Folder>,
    does: Box<dyn Fn(usize) -> String + Send + Sync>,
    counts: Arc<Counts>,
}

#[derive(Default)]
struct Counts {
    starts: AtomicUsize,
    looks: AtomicUsize,
    quits: AtomicUsize,
    /// The next look is an error in the engine.
    wrong: AtomicBool,
}

struct Session {
    out: Mutex<OwnedWriteHalf>,
    /// How many answers there were. Closed with the connection.
    answers: watch::Receiver<usize>,
}

impl Service for Engine {
    const NAME: &'static str = "dc-test";
    type Session = Session;
    type About = u32;

    async fn program(&self) -> Result<Program, String> {
        let does = (self.does)(self.counts.starts.fetch_add(1, SeqCst));
        assert_ne!(does, "an error", "as the test wants it");
        self.counts.wrong.store(does == "an error later", SeqCst);
        if does == "no settings" {
            return Err("dc-test has no settings".to_owned());
        }
        let mut program = program_of(&self.folder, "tests::supervisor::an_engine", &does);
        program.log = self.folder.0.join("logs/dc-test.log");
        if does == "nowhere" {
            program.path = self.folder.0.join("nothing");
        }
        Ok(program)
    }

    async fn greet(&self, link: UnixStream) -> Result<(Session, u32), Unfit> {
        let (read, write) = link.into_split();
        let mut read = BufReader::new(read);
        let mut line = String::new();
        if read.read_line(&mut line).await? == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
        }
        let about = match line.trim().split_once(' ') {
            Some(("ready", "2")) => 2,
            Some(("ready", other)) => return Err(Unfit::Version(other.to_owned())),
            _ => return Err(Unfit::Answer(format!("it says {line:?}"))),
        };
        let (tell, answers) = watch::channel(0);
        tokio::spawn(async move {
            while read.read_u8().await.is_ok() {
                tell.send_modify(|n| *n += 1);
            }
        });
        let out = Mutex::new(write);
        Ok((Session { out, answers }, about))
    }

    fn describe(&self, about: &u32) -> String {
        format!("dc-test {about}")
    }

    async fn broken(&self, session: &Session) -> String {
        let mut answers = session.answers.clone();
        while answers.changed().await.is_ok() {}
        "it closed the connection".to_owned()
    }

    async fn look(&self, session: &Session) {
        self.counts.looks.fetch_add(1, SeqCst);
        assert!(!self.counts.wrong.load(SeqCst), "as the test wants it");
        let mut answers = session.answers.clone();
        answers.mark_unchanged();
        let asked = session.out.lock().await.write_all(b"?").await;
        if asked.is_err() || answers.changed().await.is_err() {
            std::future::pending().await
        }
    }

    async fn quit(&self, session: &Session) {
        self.counts.quits.fetch_add(1, SeqCst);
        let _ = session.out.lock().await.write_all(b"q").await;
    }
}

struct Rig {
    folder: Arc<Folder>,
    counts: Arc<Counts>,
    supervisor: Supervisor<Engine>,
}

/// Waits long enough for everything that has to come.
fn patience() -> Patience {
    Patience {
        answer: LONG,
        look: ms(50),
        silence: LONG,
        sign: Sign::Answer,
        restart: ms(50),
        longest: LONG,
        end: LONG,
    }
}

impl Rig {
    fn new(
        name: &str,
        runs: Runs,
        patience: Patience,
        does: impl Fn(usize) -> String + Send + Sync + 'static,
    ) -> Rig {
        let folder = Folder::new(name);
        Rig::with(folder, runs, patience, None, does)
    }

    fn with(
        folder: Folder,
        runs: Runs,
        patience: Patience,
        kill: Option<fn(Pid, bool) -> bool>,
        does: impl Fn(usize) -> String + Send + Sync + 'static,
    ) -> Rig {
        let (folder, counts) = (Arc::new(folder), Arc::<Counts>::default());
        let engine = Engine {
            folder: folder.clone(),
            does: Box::new(does),
            counts: counts.clone(),
        };
        let rules = Rules {
            subject: "test engine",
            runs,
            patience,
            pid_file: folder.0.join("run/dc-test.pid"),
        };
        let supervisor = match kill {
            Some(kill) => Supervisor::with(engine, rules, kill),
            None => Supervisor::start(engine, rules),
        };
        Rig {
            folder,
            counts,
            supervisor,
        }
    }

    async fn up(&self) -> Up<Engine> {
        let work = self.supervisor.begin("up");
        let up = timeout(LONG, self.supervisor.ready(&work)).await.unwrap();
        up.unwrap_or_else(|why| panic!("{why}\n{}", self.printed()))
    }

    /// Waits until it is down and returns why.
    async fn down(&self) -> String {
        let mut health = self.supervisor.watch();
        let down = health.wait_for(|h| matches!(h, Health::Down(_)));
        match &*timeout(LONG, down).await.unwrap().unwrap() {
            Health::Down(why) => why.clone(),
            _ => unreachable!(),
        }
    }

    async fn rests(&self) {
        let mut health = self.supervisor.watch();
        let rests = health.wait_for(|h| matches!(h, Health::Resting));
        timeout(LONG, rests).await.unwrap().unwrap();
    }

    fn pid(&self) -> u32 {
        let text = fs::read_to_string(self.pid_file()).unwrap();
        text.parse().unwrap()
    }

    fn pid_file(&self) -> PathBuf {
        self.folder.0.join("run/dc-test.pid")
    }

    fn printed(&self) -> String {
        fs::read_to_string(self.folder.0.join("logs/dc-test.log")).unwrap_or_default()
    }

    fn starts(&self) -> usize {
        self.counts.starts.load(SeqCst)
    }
}

fn is_gone(pid: u32) -> bool {
    dcd_sys::command_line(pid).is_empty()
}

async fn eventually(what: &str, mut is: impl FnMut() -> bool) {
    let begun = Instant::now();
    while !is() {
        assert!(begun.elapsed() < LONG, "{what}");
        sleep(ms(10)).await;
    }
}

#[tokio::test]
async fn one_that_answers() {
    let rig = Rig::new("answers", ALWAYS, patience(), |_| "good".to_owned());
    let up = rig.up().await;
    assert_eq!(
        (*up.about, rig.supervisor.about().as_deref()),
        (2, Some(&2))
    );
    let pid = rig.pid();
    assert!(!is_gone(pid) && !up.process.is_over());
    let mode = |path: &str| {
        let path = rig.folder.0.join(path);
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    };
    let modes = ["run", "logs", "run/dc-test.pid", "logs/dc-test.log"].map(mode);
    assert_eq!(modes, [0o700, 0o700, 0o600, 0o600]);

    rig.supervisor.stop().await;
    assert!(is_gone(pid) && !rig.pid_file().exists() && up.process.is_over());
    assert_eq!(rig.down().await, "dc-test is not running");
    // It ended by itself, asked once
    assert_eq!(rig.counts.quits.load(SeqCst), 1);
    assert_eq!(rig.starts(), 1);
    // Twice does no harm, and nothing starts any more
    rig.supervisor.stop().await;
    let work = rig.supervisor.begin("late");
    assert!(rig.supervisor.ready(&work).await.is_err());
    assert_eq!(rig.supervisor.about().as_deref(), Some(&2));
}

#[tokio::test]
async fn one_that_never_answers() {
    let hasty = Patience {
        answer: ms(300),
        ..patience()
    };
    let rig = Rig::new("mute", ALWAYS, hasty, |_| "mute".to_owned());
    assert_eq!(rig.down().await, "dc-test did not answer");
    assert!(rig.supervisor.about().is_none());
    // The first ones are gone before there is another
    assert!(rig.starts() >= 2 && !rig.pid_file().exists());
    rig.supervisor.stop().await;
    assert_eq!(rig.counts.quits.load(SeqCst), 0);
}

/// The time grows with each start, else none would ever be long enough.
#[tokio::test]
async fn one_that_starts_slowly() {
    let hasty = Patience {
        answer: ms(300),
        ..patience()
    };
    let rig = Rig::new("late", ALWAYS, hasty, |_| "late 1000".to_owned());
    let mut health = rig.supervisor.watch();
    let up = health.wait_for(|h| matches!(h, Health::Up(_)));
    timeout(LONG, up).await.unwrap().unwrap();
    assert!(rig.starts() >= 3, "{}", rig.starts());
}

#[tokio::test]
async fn one_that_ends_at_once() {
    for (does, why) in [
        ("gone", "dc-test exited at start, see logs/dc-test.log"),
        ("exits", "dc-test exited at start, see logs/dc-test.log"),
        ("crash", "dc-test is not running"),
        ("nowhere", "dc-test is not installed"),
        ("no settings", "dc-test has no settings"),
    ] {
        let rig = Rig::new(does, ALWAYS, patience(), move |_| does.to_owned());
        assert_eq!(rig.down().await, why);
        // At once, at once, after 50 ms, 100, 200, 400, 800 and 1600, which are
        // not over yet
        sleep(ms(2500)).await;
        let starts = rig.starts();
        assert!((3..=7).contains(&starts), "{does}: {starts} starts");
        rig.supervisor.stop().await;
        let starts = rig.starts();
        sleep(ms(300)).await;
        assert_eq!(rig.starts(), starts);
    }
}

/// With the times of an engine, one that always crashes costs next to nothing.
#[test]
fn how_long_until_the_next() {
    let patience = Patience {
        answer: Duration::from_secs(10),
        restart: Duration::from_secs(2),
        longest: Duration::from_secs(60),
        ..patience()
    };
    let pauses = (1..=9).map(|failures| patience.pause(failures).as_secs());
    assert_eq!(pauses.collect::<Vec<_>>(), [0, 2, 4, 8, 16, 32, 60, 60, 60]);
    assert_eq!(patience.pause(u32::MAX).as_secs(), 60);
    let answers = [0, 1, 2, 3, u32::MAX].map(|failures| patience.answer(failures).as_secs());
    assert_eq!(answers, [10, 20, 40, 60, 60]);
    // Never less than at first
    let patient = Patience {
        answer: Duration::from_secs(90),
        ..patience
    };
    assert_eq!(patient.answer(5).as_secs(), 90);
}

#[tokio::test(start_paused = true)]
async fn what_it_had_to_do() {
    let work = |names: &[&str]| {
        let mut work = Work::default();
        for (name, number) in names.iter().zip(0..) {
            work.begin(number, Arc::from(*name));
        }
        work
    };
    assert_eq!(work(&[]).names(), "");
    let mut some = work(&["b", "a", "b", "c"]);
    assert_eq!(some.names(), ", at last it had to do with a, b, c");
    // Those who asked give up when they hear of its end, maybe before this does
    (0..3).for_each(|number| some.end(number));
    assert_eq!(some.names(), ", at last it had to do with a, b, c");
    sleep(ms(1001)).await;
    assert_eq!(some.names(), ", at last it had to do with c");
    some.end(3);
    some.end(3);
    assert_eq!(some.names(), ", at last it had to do with c");
    sleep(ms(1001)).await;
    assert_eq!(some.names(), "");

    let many: Vec<String> = (100..150).map(|n| n.to_string()).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let mut many = work(&many);
    let names = many.names();
    assert!(names.contains(" 100, 101,") && names.ends_with(", 131 and 18 more"));
    // Of what is over it keeps no more than it would say
    (0..50).for_each(|number| many.end(number));
    let names = many.names();
    assert!(
        names.contains(" 118, 119,") && names.ends_with(", 149"),
        "{names}"
    );
}

#[tokio::test]
async fn one_that_stands_still() {
    let hasty = Patience {
        silence: ms(500),
        ..patience()
    };
    let does = |n| if n == 0 { "stuck" } else { "good" }.to_owned();
    let rig = Rig::new("stuck", ALWAYS, hasty, does);
    // Without work it is left alone
    let mut health = rig.supervisor.watch();
    let up = health.wait_for(|h| matches!(h, Health::Up(_)));
    timeout(LONG, up).await.unwrap().unwrap();
    let first = rig.pid();
    sleep(ms(1500)).await;
    assert!(!is_gone(first));
    assert_eq!(rig.counts.looks.load(SeqCst), 0);

    let work = rig.supervisor.begin("a task");
    let up = rig.supervisor.ready(&work).await.unwrap();
    timeout(LONG, up.process.over()).await.unwrap();
    assert!(is_gone(first));
    let next = rig.supervisor.ready(&work).await.unwrap();
    assert!(!Arc::ptr_eq(&up.session, &next.session) && !next.process.is_over());
    // This one is asked again and again, and goes on
    let looks = rig.counts.looks.load(SeqCst);
    eventually("looks", || rig.counts.looks.load(SeqCst) > looks + 5).await;
    drop(work);
    sleep(ms(200)).await;
    let looks = rig.counts.looks.load(SeqCst);
    sleep(ms(500)).await;
    assert_eq!(rig.counts.looks.load(SeqCst), looks);
    assert_eq!((rig.starts(), is_gone(rig.pid())), (2, false));
}

/// One that is busy for longer than it may be silent, and one that does nothing.
#[tokio::test]
async fn another_sign_of_life() {
    let patience = Patience {
        silence: ms(800),
        sign: Sign::Activity(LONG),
        ..patience()
    };
    let does = |n| if n == 0 { "works 4000" } else { "stuck" }.to_owned();
    let rig = Rig::new("works", ALWAYS, patience, does);
    let work = rig.supervisor.begin("a task");
    let up = rig.supervisor.ready(&work).await.unwrap();
    // It answers when it is done, and all the time after that
    let looks = || rig.counts.looks.load(SeqCst);
    eventually("answers", || looks() > 3).await;
    assert!(!up.process.is_over());
    assert_eq!(rig.starts(), 1);
    rig.supervisor.restart();
    timeout(LONG, up.process.over()).await.unwrap();
    let up = rig.supervisor.ready(&work).await.unwrap();
    timeout(LONG, up.process.over()).await.unwrap();

    // Not for ever
    let patience = Patience {
        sign: Sign::Activity(ms(1500)),
        ..patience
    };
    let rig = Rig::new("works on", ALWAYS, patience, |_| "works 100000".to_owned());
    let work = rig.supervisor.begin("a task");
    let up = rig.supervisor.ready(&work).await.unwrap();
    timeout(LONG, up.process.over()).await.unwrap();
}

#[tokio::test]
async fn one_that_ends_slowly() {
    let rig = Rig::new("saves", ALWAYS, patience(), |_| "saves 700".to_owned());
    rig.up().await;
    let begun = Instant::now();
    rig.supervisor.stop().await;
    assert!(begun.elapsed() >= ms(700));
    assert!(rig.printed().contains("saved\n"), "{}", rig.printed());

    // It is asked once, also when dcd stops while it is being replaced
    let rig = Rig::new("saves once", ALWAYS, patience(), |_| "saves 700".to_owned());
    rig.up().await;
    rig.supervisor.restart();
    let quits = || rig.counts.quits.load(SeqCst);
    eventually("it is asked", || quits() == 1).await;
    sleep(ms(100)).await;
    rig.supervisor.stop().await;
    assert!(rig.printed().contains("saved\n"), "{}", rig.printed());
    assert_eq!((rig.starts(), quits()), (1, 1));

    // For longer than it may
    let hasty = Patience {
        end: ms(300),
        ..patience()
    };
    let rig = Rig::new("saves on", ALWAYS, hasty, |_| "saves 20000".to_owned());
    let up = rig.up().await;
    let begun = Instant::now();
    rig.supervisor.stop().await;
    assert!(begun.elapsed() >= ms(300) && begun.elapsed() < ms(15_000));
    assert!(up.process.is_over() && !rig.printed().contains("saved\n"));
}

#[tokio::test]
async fn one_of_another_version() {
    let rig = Rig::new("old", ALWAYS, patience(), |_| "old".to_owned());
    assert_eq!(rig.down().await, "dc-test 1 is too old");
    assert!(rig.supervisor.about().is_none());
    let rig = Rig::new("talks", ALWAYS, patience(), |_| "talks".to_owned());
    assert_eq!(rig.down().await, "dc-test did not answer");
}

/// What the log says: it closed the connection because it ended, or it ended
/// because this side has closed it.
#[test]
fn why_it_ended() {
    let how = |status| how_it_ended("an answer nobody asked for".into(), status);
    assert_eq!(
        how(Ok(ExitStatus::from_raw(0))),
        "an answer nobody asked for"
    );
    assert_eq!(how(Ok(ExitStatus::from_raw(3 << 8))), "exit status: 3");
    assert!(how(Ok(ExitStatus::from_raw(11))).starts_with("signal: 11"));
}

/// It is still there, so it could be writing.
#[tokio::test]
async fn one_that_closes_the_connection() {
    let does = |n| if n == 0 { "closes" } else { "good" }.to_owned();
    let rig = Rig::new("closes", ALWAYS, patience(), does);
    // It does so when it is asked
    let work = rig.supervisor.begin("a task");
    let first = rig.supervisor.ready(&work).await.unwrap();
    timeout(LONG, first.process.over()).await.unwrap();
    let up = rig.up().await;
    assert!(!up.process.is_over());
    assert_eq!(rig.starts(), 2);
}

/// The child keeps the connection open, and would hold the files too.
#[tokio::test]
async fn one_that_leaves_a_child_behind() {
    // Killed with it, or not to be killed
    for kill in [None, Some(in_vain as fn(Pid, bool) -> bool)] {
        let does = |n| if n == 0 { "parent" } else { "good" }.to_owned();
        let folder = Folder::new(&format!("parent {}", kill.is_some()));
        let rig = Rig::with(folder, ALWAYS, patience(), kill, does);
        // It ends when it is asked
        let work = rig.supervisor.begin("a task");
        let first = rig.supervisor.ready(&work).await.unwrap();
        let (pid, printed) = (rig.pid(), rig.printed());
        let child = printed.lines().find_map(|line| line.split("child ").nth(1));
        let child: u32 = child.unwrap().parse().unwrap();
        assert!(!is_gone(child));
        if kill.is_some() {
            eventually("its end", || is_gone(pid)).await;
            sleep(ms(500)).await;
            assert!(!first.process.is_over() && rig.starts() == 1);
            signal(child, Signal::KILL);
        }
        timeout(LONG, first.process.over()).await.unwrap();
        assert!(is_gone(child));
        rig.up().await;
        assert_eq!(rig.starts(), 2);
        rig.supervisor.stop().await;
    }
}

fn signal(pid: u32, signal: Signal) {
    let pid = Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
    kill_process(pid, signal).unwrap();
}

/// A process with the name of the program in an older version, which is started
/// by its path.
fn former(name: &str) -> Child {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .arg0(name)
        .args(["--exact", "tests::supervisor::a_sleeper", "--ignored"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

/// Keeps it from hearing the signal that asks it to end.
async fn deafen(child: &Child) {
    signal(child.id(), Signal::STOP);
    // The other signal would come first if it did not stand still yet
    let stat = format!("/proc/{}/stat", child.id());
    eventually("it stands still", || {
        fs::read_to_string(&stat).unwrap().contains(") T ")
    })
    .await;
}

#[tokio::test]
async fn one_that_was_left_behind() {
    let patience = Patience {
        end: ms(500),
        ..patience()
    };
    let mut others = Vec::new();
    for (case, name, ends) in [
        ("former", "/share/x/.qpkg/DownloadCenter/bin/dc-test", true),
        // It does not hear the signal that asks it to end
        ("deaf", "dc-test", true),
        // Another program has its number by now
        ("other", "/usr/bin/dc-testing", false),
    ] {
        let mut former = former(name);
        eventually("a name", || !is_gone(former.id())).await;
        if case == "deaf" {
            deafen(&former).await;
        }
        let folder = Folder::new(case);
        fs::create_dir_all(folder.0.join("run")).unwrap();
        let file = folder.0.join("run/dc-test.pid");
        fs::write(&file, format!("{}\n", former.id())).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        let rig = Rig::with(folder, ALWAYS, patience, None, |_| "good".to_owned());
        rig.up().await;
        assert_eq!(former.try_wait().unwrap().is_some(), ends, "{case}");
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(rig.starts(), 1);
        others.push(former);
    }
    // Not a number, one of nobody, and what must never get a signal
    for (n, text) in ["", "dc-test", "0", "1", "-1", "4194304", "99999999999"]
        .into_iter()
        .enumerate()
    {
        let folder = Folder::new(&format!("number {n}"));
        fs::create_dir_all(folder.0.join("run")).unwrap();
        fs::write(folder.0.join("run/dc-test.pid"), text).unwrap();
        let rig = Rig::with(folder, ALWAYS, patience, None, |_| "good".to_owned());
        rig.up().await;
    }
    for mut former in others {
        let _ = former.kill();
        former.wait().unwrap();
    }
}

#[tokio::test]
async fn one_that_rests() {
    let runs = Runs::WhenNeeded(ms(400));
    let rig = Rig::new("rests", runs, patience(), |_| "saves".to_owned());
    // Once, to learn what it can do, and that stays known
    rig.rests().await;
    eventually("the end", || !rig.pid_file().exists()).await;
    assert!(rig.printed().contains("saved\n"));
    assert_eq!(rig.supervisor.about().as_deref(), Some(&2));
    sleep(ms(600)).await;
    assert_eq!(rig.starts(), 1);
    // Not for a restart either
    rig.supervisor.restart();
    sleep(ms(300)).await;
    assert_eq!(rig.starts(), 1);

    let work = rig.supervisor.begin("a task");
    let up = timeout(LONG, rig.supervisor.ready(&work)).await.unwrap();
    let up = up.unwrap();
    assert_eq!(rig.starts(), 2);
    // Not as long as there is something to do, or for a shorter time
    for _ in 0..4 {
        sleep(ms(300)).await;
        let other = rig.supervisor.begin("another");
        drop(other);
    }
    sleep(ms(600)).await;
    assert!(!up.process.is_over());
    drop(work);
    for _ in 0..4 {
        sleep(ms(200)).await;
        drop(rig.supervisor.begin("a short one"));
    }
    assert!(!up.process.is_over());
    timeout(LONG, up.process.over()).await.unwrap();
    rig.rests().await;
    assert_eq!((rig.starts(), rig.counts.quits.load(SeqCst)), (2, 2));
}

/// Work that begins just when the program is to rest gets one that lives.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn work_at_the_last_moment() {
    let runs = Runs::WhenNeeded(ms(30));
    let rig = Rig::new("moments", runs, patience(), |_| "good".to_owned());
    drop(rig.up().await);
    for n in 0..60 {
        sleep(ms(20) + Duration::from_micros(n * 400)).await;
        let work = rig.supervisor.begin("a task");
        let up = timeout(LONG, rig.supervisor.ready(&work)).await.unwrap();
        let up = up.unwrap_or_else(|why| panic!("{n}: {why}"));
        sleep(ms(40)).await;
        assert!(!up.process.is_over() && up.session.answers.has_changed().is_ok());
    }
    let starts = rig.starts();
    assert!(starts > 5, "it hardly ever rested: {starts} starts");
}

#[tokio::test]
async fn other_settings() {
    let rig = Rig::new("settings", ALWAYS, patience(), |_| "saves".to_owned());
    let up = rig.up().await;
    let mut health = rig.supervisor.watch();
    health.mark_unchanged();
    rig.supervisor.restart();
    // Never down meanwhile
    loop {
        timeout(LONG, health.changed()).await.unwrap().unwrap();
        match &*health.borrow_and_update() {
            Health::Starting => {}
            Health::Up(_) => break,
            Health::Resting | Health::Down(_) => panic!("down"),
        }
    }
    assert!(up.process.is_over() && rig.printed().contains("saved\n"));
    assert_eq!((rig.starts(), rig.counts.quits.load(SeqCst)), (2, 1));

    // One that did not start is tried at once, not after half a minute
    let slow = Patience {
        restart: LONG,
        ..patience()
    };
    let does = |n| if n < 2 { "exits" } else { "good" }.to_owned();
    let rig = Rig::new("mended", ALWAYS, slow, does);
    rig.down().await;
    rig.supervisor.restart();
    let mut health = rig.supervisor.watch();
    let up = health.wait_for(|h| matches!(h, Health::Up(_)));
    timeout(LONG / 2, up).await.unwrap().unwrap();
}

/// What a signal does to a process that waits for a disk: nothing.
fn in_vain(group: Pid, _: bool) -> bool {
    test_kill_process_group(group).is_ok()
}

#[tokio::test]
async fn one_that_cannot_be_killed() {
    let hasty = Patience {
        silence: ms(300),
        end: ms(300),
        ..patience()
    };
    let does = |n| if n == 0 { "stuck" } else { "good" }.to_owned();
    let folder = Folder::new("hangs");
    let rig = Rig::with(folder, ALWAYS, hasty, Some(in_vain), does);
    let work = rig.supervisor.begin("a task");
    let up = rig.supervisor.ready(&work).await.unwrap();
    let pid = rig.pid();
    let why = "dc-test does not end, maybe because of a disk";
    assert_eq!(rig.down().await, why);
    // No other one, and nobody is told that it is gone
    sleep(ms(1000)).await;
    assert!(!is_gone(pid) && !up.process.is_over());
    assert_eq!(rig.starts(), 1);
    // The disk is there again
    signal(pid, Signal::KILL);
    timeout(LONG, up.process.over()).await.unwrap();
    let mut health = rig.supervisor.watch();
    let next = health.wait_for(|h| matches!(h, Health::Up(_)));
    timeout(LONG, next).await.unwrap().unwrap();
    assert_eq!(rig.starts(), 2);
}

/// Neither dcd's own end nor anything else waits for it.
#[tokio::test]
async fn stopping_at_any_time() {
    let hasty = Patience {
        silence: ms(300),
        end: ms(300),
        ..patience()
    };
    // While it runs, and while the supervisor waits for its end already
    for waits in [false, true] {
        let folder = Folder::new(&format!("stop {waits}"));
        let rig = Rig::with(folder, ALWAYS, hasty, Some(in_vain), |_| "stuck".to_owned());
        let work = rig.supervisor.begin("a task");
        let up = rig.supervisor.ready(&work).await.unwrap();
        if waits {
            rig.down().await;
        }
        let begun = Instant::now();
        rig.supervisor.stop().await;
        assert!(begun.elapsed() < Duration::from_secs(10));
        // The next dcd has to know about it
        assert!(!up.process.is_over() && rig.pid_file().exists());
        assert!(timeout(ms(200), up.process.over()).await.is_err());
    }
    // While it waits for the first answer, or for the next start
    for does in ["mute", "exits"] {
        let slow = Patience {
            restart: LONG,
            ..patience()
        };
        let folder = Folder::new(&format!("stop {does}"));
        let rig = Rig::with(folder, ALWAYS, slow, None, move |_| does.to_owned());
        match does {
            "mute" => eventually("a start", || rig.pid_file().exists()).await,
            _ => drop(rig.down().await),
        }
        let begun = Instant::now();
        rig.supervisor.stop().await;
        assert!(begun.elapsed() < Duration::from_secs(10));
        assert!(!rig.pid_file().exists());
    }
    // While it waits for the end of an earlier one
    let mut deaf = former("dc-test");
    eventually("a name", || !is_gone(deaf.id())).await;
    deafen(&deaf).await;
    let folder = Folder::new("stop former");
    fs::create_dir_all(folder.0.join("run")).unwrap();
    fs::write(folder.0.join("run/dc-test.pid"), deaf.id().to_string()).unwrap();
    let rig = Rig::with(folder, ALWAYS, patience(), None, |_| "good".to_owned());
    sleep(ms(200)).await;
    let begun = Instant::now();
    rig.supervisor.stop().await;
    assert!(begun.elapsed() < Duration::from_secs(10));
    assert_eq!(
        fs::read_to_string(rig.pid_file()).unwrap(),
        deaf.id().to_string()
    );
    deaf.kill().unwrap();
    deaf.wait().unwrap();
}

/// In the engine, not in the program: it is ended, and there is another one.
#[tokio::test]
async fn errors_of_the_engine() {
    let does = |n: usize| ["an error later", "an error", "an error", "good"][n.min(3)].to_owned();
    let rig = Rig::new("errors", ALWAYS, patience(), does);
    let work = rig.supervisor.begin("a task");
    let first = rig.supervisor.ready(&work).await.unwrap();
    let pid = rig.pid();
    timeout(LONG, first.process.over()).await.unwrap();
    assert!(is_gone(pid));
    let mut health = rig.supervisor.watch();
    let up = health.wait_for(|h| matches!(h, Health::Up(_)));
    timeout(LONG, up).await.unwrap().unwrap();
    assert_eq!(rig.starts(), 4);
    rig.supervisor.stop().await;

    // One that does nothing else costs no more than a program that crashes
    let rig = Rig::new("only errors", ALWAYS, patience(), |_| "an error".to_owned());
    assert_eq!(rig.down().await, "dc-test is not running");
    sleep(ms(2500)).await;
    assert!((3..=8).contains(&rig.starts()), "{}", rig.starts());
    rig.supervisor.stop().await;
}

/// What is sent to its group does not reach it.
#[tokio::test]
async fn one_that_goes_to_another_group() {
    let hasty = Patience {
        silence: ms(300),
        end: ms(300),
        ..patience()
    };
    let does = |n| if n == 0 { "strays" } else { "good" }.to_owned();
    let rig = Rig::new("strays", ALWAYS, hasty, does);
    let work = rig.supervisor.begin("a task");
    let first = rig.supervisor.ready(&work).await.unwrap();
    let pid = rig.pid();
    assert!(rig.printed().contains("strays: true"), "{}", rig.printed());
    timeout(LONG, first.process.over()).await.unwrap();
    assert!(is_gone(pid));
    rig.up().await;
}

#[tokio::test]
async fn without_a_handle() {
    let rig = Rig::new("dropped", ALWAYS, patience(), |_| "saves".to_owned());
    let up = rig.up().await;
    let pid = rig.pid();
    let Rig {
        supervisor, folder, ..
    } = rig;
    drop(supervisor);
    timeout(LONG, up.process.over()).await.unwrap();
    assert!(is_gone(pid));
    let printed = fs::read_to_string(folder.0.join("logs/dc-test.log")).unwrap();
    assert!(printed.contains("saved\n"));
}

/// Not a test by itself: a process that has nothing but a supervisor, and says
/// how often it woke up while there was nothing to do.
#[tokio::test]
#[ignore = "started by the next one"]
async fn an_idle_process() {
    let rests = std::env::args().any(|a| a == "rests");
    let runs = if rests {
        Runs::WhenNeeded(ms(100))
    } else {
        ALWAYS
    };
    let rig = Rig::new("idle", runs, patience(), |_| "good".to_owned());
    if rests {
        rig.rests().await;
    } else {
        rig.up().await;
    }
    let wakes = || -> u64 {
        let threads = fs::read_dir("/proc/self/task").unwrap();
        let status = threads.map(|t| fs::read_to_string(t.unwrap().path().join("status")).unwrap());
        let count = status.map(|status| {
            let mut lines = status.lines();
            let line = lines.find_map(|l| l.strip_prefix("voluntary_ctxt_switches:"));
            line.unwrap().trim().parse::<u64>().unwrap()
        });
        count.sum()
    };
    sleep(ms(1000)).await;
    let before = wakes();
    sleep(ms(5000)).await;
    println!("woke {}", wakes() - before);
}

#[test]
fn nothing_wakes_up() {
    for case in ["rests", "runs"] {
        let mut command = Command::new(std::env::current_exe().unwrap());
        let function = "tests::supervisor::an_idle_process";
        command.args(["--exact", function, "--ignored", "--nocapture", "--", case]);
        let output = command.output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        let woke = text.lines().find_map(|line| line.split("woke ").nth(1));
        let woke: u64 = woke.unwrap_or_else(|| panic!("{text}")).parse().unwrap();
        // The sleep itself takes three, also when it is four times as long
        assert!(woke <= 3, "{case}: woke {woke} times in 5 s");
    }
}

#[test]
fn the_user_is_free() {
    // Else the programs here run as root, and what is tested is not the same
    assert!(is_free(59991));
}
