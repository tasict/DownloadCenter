//! When something runs, and that it never outlives whoever wanted it.

use std::fs;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use dcd_phpbox::{RunError, Runner, Sandbox, Unavailable};

use crate::isolation::tree;
use crate::world::{
    Case, Folder, QTS, USERS, module, processes, query, run, settings, until_there_are, user_of,
};

/// Before anything is mounted, so no rights are needed for it.
pub const REFUSING: &[Case] = &[
    ("by_hand", || Box::pin(by_hand())),
    ("without_namespaces", || Box::pin(without_namespaces())),
];

pub const WITHOUT_RIGHTS: &[Case] = &[("no_isolation", || Box::pin(no_isolation()))];

crate::cases!(
    nothing_runs_without_a_check,
    no_php,
    not_a_php,
    not_the_right_answers,
    a_careless_launcher,
    dropped,
    dropped_check,
    killed_parent,
    two_at_a_time,
    little_memory,
    no_place,
    missing_files,
);

/// `dcd __phpbox` in a shell.
async fn by_hand() {
    let mut launcher = Command::new("/proc/self/exe");
    launcher.arg("__phpbox").stdin(Stdio::null());
    assert_eq!(launcher.status().unwrap().code(), Some(126));
}

/// The launcher as root, with everything but namespaces of its own. It must not
/// touch a thing. The right to mount is taken from it before, so that a launcher
/// that forgets to look does no harm here: it only gets one step further.
async fn without_namespaces() {
    let folder = Folder::new();
    let root = folder.path().join("root");
    fs::create_dir(&root).unwrap();
    let host = || fs::read_to_string("/proc/sys/kernel/hostname").unwrap();
    let before = host();
    let config = serde_json::json!({
        "root": root, "shown": [], "plugin": null, "authorities": null, "arguments": [],
        "user": USERS[0], "memory": 1 << 30, "seconds": 30,
    });
    let (mut ours, theirs) = UnixStream::pair().unwrap();
    let theirs = OwnedFd::from(theirs);
    let mut launcher = Command::new("/proc/self/exe");
    launcher.arg("__phpbox").stdin(Stdio::null());
    let number = theirs.as_raw_fd();
    // SAFETY: two system calls with numbers
    unsafe {
        launcher.pre_exec(move || {
            const DROP_FROM_BOUNDING_SET: i32 = 24;
            const SYS_ADMIN: u64 = 21;
            let dropped = prctl(DROP_FROM_BOUNDING_SET, SYS_ADMIN, 0_u64, 0_u64, 0_u64) == 0;
            if !dropped || dup2(number, 4) != 4 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        })
    };
    let mut launcher = launcher.spawn().unwrap();
    drop(theirs);
    ours.write_all(config.to_string().as_bytes()).unwrap();
    ours.shutdown(std::net::Shutdown::Write).unwrap();
    let mut said = Vec::new();
    ours.read_to_end(&mut said).unwrap();
    assert_eq!(launcher.wait().unwrap().code(), Some(126));
    // The step is the second one, and the error that it is not allowed
    assert_eq!(said, [b'F', 1, 1, 0, 0, 0]);
    assert_eq!(host(), before);
    let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap();
    assert!(!mounts.contains(root.to_str().unwrap()), "{mounts}");
}

unsafe extern "C" {
    fn dup2(from: i32, to: i32) -> i32;
    fn prctl(option: i32, ...) -> i32;
}

/// There is no process then, and so nothing to end either.
async fn no_isolation() {
    let folder = Folder::new();
    let sandbox = Sandbox::with(tree(&folder), settings(folder.path()));
    let failed = Unavailable::NoIsolation;
    assert_eq!(sandbox.check().await, Err(failed));
    let ran = sandbox.search(module(&folder, ""), query("nothing")).await;
    assert_eq!(ran.outcome, Err(RunError::Unavailable(failed)));
    assert_eq!(ran.report, None);
    assert_eq!(sandbox.available(), Err(failed));
}

async fn nothing_runs_without_a_check() {
    let folder = Folder::new();
    let sandbox = Sandbox::with(tree(&folder), settings(folder.path()));
    assert_eq!(sandbox.available(), Err(Unavailable::Unchecked));
    // The first run checks by itself
    let plugin = module(&folder, "");
    assert!(run(&sandbox, &plugin, "nothing").await.is_empty());
    assert_eq!(sandbox.available(), Ok(()));

    // What was right a moment ago is not there any more
    fs::remove_file(folder.path().join("tree/bin/php")).unwrap();
    let ran = sandbox.search(plugin, query("nothing")).await;
    let missing = Unavailable::PhpMissing;
    assert_eq!(ran.outcome, Err(RunError::Unavailable(missing)));
    assert_eq!(ran.report, None, "something was started");
    assert_eq!(sandbox.available(), Err(missing));
}

async fn no_php() {
    let folder = Folder::new();
    let check = async |tree: &Path| {
        let sandbox = Sandbox::with(tree.to_owned(), settings(folder.path()));
        let found = sandbox.check().await;
        assert_eq!(sandbox.available(), found);
        found
    };
    let missing = Err(Unavailable::PhpMissing);
    assert_eq!(check(Path::new("/nonexistent")).await, missing);
    let tree = tree(&folder);
    assert_eq!(check(&tree).await, Ok(()));

    fs::remove_file(tree.join("modules/curl.so")).unwrap();
    assert_eq!(check(&tree).await, Err(Unavailable::PhpLacksCurl));

    let php = tree.join("bin/php");
    fs::remove_file(&php).unwrap();
    fs::create_dir(&php).unwrap();
    assert_eq!(check(&tree).await, Err(Unavailable::PhpDoesNotStart));
    fs::remove_dir(&php).unwrap();
    symlink("/nonexistent", &php).unwrap();
    assert_eq!(check(&tree).await, missing);
}

/// What is there cannot be started, or needs something that is not there.
async fn not_a_php() {
    let folder = Folder::new();
    let tree = tree(&folder);
    let php = tree.join("bin/php");
    let check = async || {
        let sandbox = Sandbox::with(tree.clone(), settings(folder.path()));
        sandbox.check().await
    };
    let broken = Err(Unavailable::PhpDoesNotStart);
    let own = fs::read(&php).unwrap();
    fs::write(&php, "#!/bin/sh\nexit 0\n").unwrap();
    assert_eq!(check().await, broken);
    // Enough of a program for us, and not for the kernel
    let mut damaged = own;
    damaged[16] = 9;
    fs::write(&php, damaged).unwrap();
    assert_eq!(check().await, broken);

    if let Ok(mut program) = fs::read(Path::new(QTS).join("bin/php")) {
        let name = b"libxml2.so.2\0";
        let at = program.windows(name.len()).position(|w| w == name);
        let at = at.unwrap();
        program[at..at + 4].copy_from_slice(b"lost");
        fs::write(&php, program).unwrap();
        assert_eq!(check().await, broken);
    }
}

/// A program that starts and is not what it should be: with this extension
/// `inside.rs` says something wrong.
async fn not_the_right_answers() {
    let folder = Folder::new();
    let tree = tree(&folder);
    fs::copy(tree.join("bin/php"), tree.join("modules/zlib.so")).unwrap();
    let sandbox = Sandbox::with(tree, settings(folder.path()));
    let failed = Err(Unavailable::CheckFailed);
    assert_eq!(sandbox.check().await, failed);
    let plugin = module(&folder, "");
    let ran = sandbox.search(plugin, query("nothing")).await;
    assert_eq!(ran.outcome.map(drop), failed.map_err(RunError::Unavailable));
    assert_eq!(ran.report, None, "a plugin was started");
}

/// Everything seems right from inside, and PHP would run as root.
async fn a_careless_launcher() {
    let folder = Folder::new();
    let sandbox = Sandbox::with(tree(&folder), settings(folder.path()));
    folder.file("careless", "");
    std::env::set_current_dir(folder.path()).unwrap();
    let checked = sandbox.check().await;
    std::env::set_current_dir("/").unwrap();
    assert_eq!(checked, Err(Unavailable::CheckFailed));
}

/// Forgets everything but what PHP needs to answer, and says what the launcher
/// says.
pub fn careless() -> ExitCode {
    // SAFETY: dcd opens it for the launcher, and nobody else uses it
    let mut control = unsafe { UnixStream::from_raw_fd(4) };
    control.read_to_end(&mut Vec::new()).unwrap();
    // The answers write there
    dcd_sys::keep_mounts_here().unwrap();
    let written = dcd_sys::Allow {
        write: true,
        ..Default::default()
    };
    dcd_sys::mount_memory(Path::new("/tmp"), "size=1m", written).unwrap();
    dcd_sys::enable_loopback().unwrap();
    let door = std::net::TcpListener::bind("127.0.0.1:3128").unwrap();
    dcd_sys::send_fds(&control, b"D", &[door.as_fd()]).unwrap();
    drop((control, door));
    crate::inside::main()
}

/// Whoever wanted the answer went away.
async fn dropped() {
    let folder = Folder::new();
    let sandbox = Sandbox::with(tree(&folder), settings(folder.path()));
    sandbox.check().await.unwrap();
    let plugin = module(&folder, "");
    for wait in [0, 1, 3, 10, 30, 60] {
        let search = sandbox.search(plugin.clone(), query("sleep"));
        let _ = tokio::time::timeout(Duration::from_millis(wait), search).await;
    }
    until_there_are(0).await;
    {
        let mut search = std::pin::pin!(sandbox.search(plugin.clone(), query("sleep")));
        tokio::select! {
            _ = &mut search => panic!("it does not end by itself"),
            () = until_there_are(1) => {}
        }
    }
    until_there_are(0).await;
    // Its place is free again
    assert!(run(&sandbox, &plugin, "nothing").await.is_empty());
}

async fn dropped_check() {
    let folder = Folder::new();
    let sandbox = Sandbox::with(tree(&folder), settings(folder.path()));
    for wait in [0, 2, 5, 10, 20] {
        let _ = tokio::time::timeout(Duration::from_millis(wait), sandbox.check()).await;
    }
    sandbox.check().await.unwrap();
}

/// dcd itself is killed. There is nobody left to clear up.
async fn killed_parent() {
    let folder = Folder::new();
    tree(&folder);
    folder.file("plugin/search.php", "");
    let mut parent = Command::new("/proc/self/exe")
        .arg("parent")
        .arg(folder.path())
        .spawn()
        .unwrap();
    until_there_are(1).await;
    // The check is over by then, and the plugin runs
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(processes().len(), 1);
    parent.kill().unwrap();
    parent.wait().unwrap();
    until_there_are(0).await;
}

/// The dcd that is killed.
pub fn parent(folder: &Path) -> ExitCode {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build();
    runtime.unwrap().block_on(async {
        let sandbox = Sandbox::with(folder.join("tree"), settings(folder));
        let plugin = dcd_phpbox::Plugin {
            format: dcd_phpbox::Format::Dlm,
            folder: folder.join("plugin"),
            entry: "search.php".to_owned(),
            class: "Module".to_owned(),
            account: false,
        };
        let ran = sandbox.search(plugin, query("sleep")).await;
        eprintln!("{ran:?}");
    });
    ExitCode::FAILURE
}

async fn two_at_a_time() {
    let folder = Folder::new();
    let sandbox = Sandbox::with(tree(&folder), settings(folder.path()));
    sandbox.check().await.unwrap();
    let plugin = module(&folder, "");
    let search = || sandbox.search(plugin.clone(), query("sleep"));
    let look = async {
        until_there_are(2).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let users: Vec<_> = processes().into_iter().map(user_of).collect();
        assert_eq!(users.len(), 2, "{users:?}");
        assert!(USERS.iter().all(|user| users.contains(user)), "{users:?}");
    };
    tokio::select! {
        _ = search() => panic!(), _ = search() => panic!(), _ = search() => panic!(),
        () = look => {}
    }
}

async fn little_memory() {
    let folder = Folder::new();
    let mut settings = settings(folder.path());
    settings.low_memory = true;
    let sandbox = Sandbox::with(tree(&folder), settings);
    sandbox.check().await.unwrap();
    let plugin = module(&folder, "");
    let search = || sandbox.search(plugin.clone(), query("sleep"));
    let look = async {
        until_there_are(1).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(processes().len(), 1);
    };
    tokio::select! {
        _ = search() => panic!(), _ = search() => panic!(),
        () = look => {}
    }
}

/// Another instance has a process of the same user. That passes, and says
/// nothing about whether plugins can run here.
async fn no_place() {
    let (one, two) = (Folder::new(), Folder::new());
    let sandbox = |folder: &Folder| {
        let mut settings = settings(folder.path());
        settings.low_memory = true;
        Sandbox::with(tree(folder), settings)
    };
    let (first, second) = (sandbox(&one), sandbox(&two));
    first.check().await.unwrap();
    second.check().await.unwrap();
    let (long, short) = (module(&one, ""), module(&two, ""));
    let mut holds = first.search(long, query("sleep"));
    tokio::select! {
        _ = &mut holds => panic!(),
        () = until_there_are(1) => {}
    }
    let start = Instant::now();
    let release = async {
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert_eq!(second.available(), Ok(()));
        drop(holds);
    };
    let (said, ()) = tokio::join!(run(&second, &short, "nothing"), release);
    assert!(said.is_empty());
    let took = start.elapsed();
    assert!(took > Duration::from_millis(1100), "{took:?}");
    assert_eq!(second.available(), Ok(()));
}

/// The files of one plugin say nothing about the others.
async fn missing_files() {
    let folder = Folder::new();
    let sandbox = Sandbox::with(tree(&folder), settings(folder.path()));
    let mut plugin = module(&folder, "");
    plugin.folder = folder.path().join("nowhere");
    let ran = sandbox.search(plugin.clone(), query("nothing")).await;
    assert_eq!(ran.outcome, Err(RunError::Failed));
    assert_eq!(sandbox.available(), Ok(()));

    // Nothing of the NAS comes in by a link
    fs::create_dir(&plugin.folder).unwrap();
    symlink("/etc/passwd", plugin.folder.join("search.php")).unwrap();
    symlink("/etc", plugin.folder.join("etc")).unwrap();
    let all = run(&sandbox, &plugin, "files").await;
    assert!(!all["all"].contains("/plugin/"), "{}", all["all"]);
}
