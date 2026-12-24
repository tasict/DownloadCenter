//! The test program starts itself: `the_program` is what an engine does first,
//! and then tries what it should not be able to.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use dcd_sys::{Apart, CapabilitySet, Instruction, Limit, Resource, Signal};
use tokio::io::AsyncReadExt;
use tokio::time::timeout;

use crate::etc::Etc;
use crate::{Account, Family, Program, Running, account, is_free};

/// One nobody has, and not one of an installed package.
const USER: u32 = 59991;
const PATIENCE: Duration = Duration::from_secs(20);

pub(super) struct Folder(pub PathBuf);

impl Folder {
    pub fn new(name: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("dcd-sidecar-{}-{name}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Folder(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn program(folder: &Folder, does: &str) -> Program {
    program_of(folder, "tests::start::the_program", does)
}

/// One whose number is taken.
fn root() -> Account {
    account(Path::new("/"), 0)
}

/// A program that is a function here.
pub(super) fn program_of(folder: &Folder, function: &str, does: &str) -> Program {
    let arguments = ["--exact", function, "--ignored", "--nocapture"];
    let arguments = arguments
        .into_iter()
        .chain(["--test-threads=1", "--", does]);
    Program {
        name: "dc-test",
        path: std::env::current_exe().unwrap(),
        arguments: arguments.map(Into::into).collect(),
        log: folder.0.join("log"),
        user: account(Path::new("/"), USER),
        keep: CapabilitySet::empty(),
        limits: vec![(Resource::OpenFiles, Limit::both(100))],
        at_the_end: Signal::KILL,
        families: vec![Family::Inet],
        refused: &[],
        writes_files: true,
        view: None,
    }
}

async fn answer(running: &mut Running) -> String {
    let mut text = String::new();
    let read = running.link.read_to_string(&mut text);
    timeout(PATIENCE, read).await.unwrap().unwrap();
    text
}

/// Not a test by itself: with `--ignored` alone it is run without a connection.
#[test]
#[ignore = "started by the others"]
fn the_program() {
    let does = std::env::args().next_back().unwrap_or_default();
    let Ok(link) = dcd_sys::inherited(0) else {
        return;
    };
    let mut link = UnixStream::from(link);
    if link.peer_addr().is_err() {
        return;
    }
    if does == "ends" {
        return;
    }
    if does == "is silent" {
        std::thread::sleep(PATIENCE * 2);
    }
    let filter = filter_from(&mut link);
    if does == "refuses" {
        link.write_all(&22_i32.to_le_bytes()).unwrap();
        return;
    }
    dcd_sys::filter_calls(&filter).unwrap();
    link.write_all(&0_i32.to_le_bytes()).unwrap();
    match &*does {
        "waits" => drop(link.read(&mut [0])),
        "hangs" => std::thread::sleep(PATIENCE * 2),
        "changes files" => link.write_all(changes_files().as_bytes()).unwrap(),
        "looks around" => {
            link.write_all(around().as_bytes()).unwrap();
            // As long as there is somebody who reads
            while link.read(&mut [0]).is_ok_and(|n| n > 0) {
                link.write_all(around().as_bytes()).unwrap();
            }
        }
        _ => link.write_all(tries().as_bytes()).unwrap(),
    }
}

/// What there is, and what it was told.
fn around() -> String {
    let names = |path: &str| {
        let names = fs::read_dir(path).unwrap().map(|name| name.unwrap());
        let mut names = Vec::from_iter(names.map(|name| name.file_name()));
        names.sort_unstable();
        names
    };
    let hosts = fs::read_to_string("/etc/hosts").unwrap_or_default();
    let env = Vec::from_iter(std::env::vars_os().filter(|(name, _)| name != "TZ"));
    let all = (names("/"), names("/etc"), hosts, env);
    format!("{all:?}\n")
}

/// What dcd says first.
pub(super) fn filter_from(link: &mut UnixStream) -> Vec<Instruction> {
    let mut length = [0; 4];
    link.read_exact(&mut length).unwrap();
    let mut bytes = vec![0; u32::from_le_bytes(length) as usize];
    link.read_exact(&mut bytes).unwrap();
    bytes.as_chunks().0.iter().map(instruction).collect()
}

fn instruction(bytes: &[u8; 8]) -> Instruction {
    let [a, b, jump_true, jump_false, c, d, e, f] = *bytes;
    Instruction {
        code: u16::from_ne_bytes([a, b]),
        jump_true,
        jump_false,
        value: u32::from_ne_bytes([c, d, e, f]),
    }
}

/// What came of what an engine should not do, and of what it has to.
fn tries() -> String {
    let said = |name: &str, result: io::Result<()>| match result {
        Ok(()) => format!("{name}: ok\n"),
        Err(error) => format!("{name}: {}\n", error.raw_os_error().unwrap_or(-1)),
    };
    let mut text = format!("name: {}\n", std::env::args().next().unwrap());
    text += &format!("folder: {}\n", std::env::current_dir().unwrap().display());
    text += &format!("ids: {:?}\n", dcd_sys::user_ids().unwrap());
    let files = dcd_sys::set_limit(None, Resource::OpenFiles, Limit::both(100)).unwrap();
    text += &format!("files: {:?}\n", files.hard);
    text += &said("shadow", File::open("/etc/shadow").map(drop));
    text += &said(
        "another program",
        Command::new("/bin/true").status().map(drop),
    );
    let apart = Apart::start(c"/bin/true", c"true", &[]);
    text += &said("a namespace", apart.map(drop));
    text += &said("a socket of its own", UnixStream::pair().map(drop));
    text += &said("a unix socket", UnixStream::connect("/nothing").map(drop));
    text += &said("a port", TcpListener::bind("127.0.0.1:0").map(drop));
    let thread = std::thread::Builder::new().spawn(|| ());
    text += &said("a thread", thread.map(|thread| thread.join().unwrap()));
    text
}

/// What came of changing the file that it prints to, by its name and otherwise.
fn changes_files() -> String {
    use std::os::fd::AsFd;
    let path = fs::read_link("/proc/self/fd/1").unwrap();
    let open = |options: &mut fs::OpenOptions| options.open("/proc/self/fd/1").map(drop);
    let given = File::from(io::stdout().as_fd().try_clone_to_owned().unwrap());
    let said = |name: &str, result: io::Result<()>| match result {
        Ok(()) => format!("{name}: ok\n"),
        Err(error) => format!("{name}: {}\n", error.raw_os_error().unwrap_or(-1)),
    };
    let mut text = said("read", open(File::options().read(true)));
    text += &said("write", open(File::options().write(true)));
    text += &said("extend", open(File::options().append(true)));
    text += &said("empty", open(File::options().write(true).truncate(true)));
    text += &said(
        "another",
        File::create(path.with_extension("new")).map(drop),
    );
    text += &said("given: write", (&given).write_all(b"written\n"));
    text += &said("given: size", given.set_len(0));
    text += &said("rename", fs::rename(&path, path.with_extension("old")));
    text += &said("remove", fs::remove_file(&path));
    text += &said(
        "rights",
        fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o666)),
    );
    text
}

/// As root, whose files these are.
#[tokio::test]
async fn one_that_is_given_its_files() {
    if !dcd_sys::is_root() {
        return;
    }
    let folder = Folder::new("files");
    let mut program = program(&folder, "changes files");
    (program.user, program.writes_files) = (root(), false);
    program.refused = &crate::FOR_OWNERS;
    let mut running = timeout(PATIENCE, program.start()).await.unwrap().unwrap();
    let said = answer(&mut running).await;
    assert_eq!(
        said,
        "read: ok\nwrite: 1\nextend: 1\nempty: 1\nanother: 1\ngiven: write: ok\n\
         given: size: 1\nrename: 1\nremove: 1\nrights: 1\n"
    );
    assert!(printed(&folder).contains("written\n"));

    // One that may
    let folder = Folder::new("any files");
    let mut program = self::program(&folder, "changes files");
    program.user = root();
    let mut running = timeout(PATIENCE, program.start()).await.unwrap().unwrap();
    let said = answer(&mut running).await;
    let refused: Vec<_> = said
        .lines()
        .filter(|line| !line.ends_with(": ok"))
        .collect();
    // It is not there any more
    assert_eq!(refused, ["remove: 2", "rights: 2"]);
}

#[tokio::test]
async fn only_what_it_should() {
    if !dcd_sys::is_root() {
        return;
    }
    let folder = Folder::new("rights");
    // Nobody else gets to where the program is
    fs::set_permissions(
        &folder.0,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let mut program = program(&folder, "tries");
    let copy = folder.0.join("program");
    fs::copy(&program.path, &copy).unwrap();
    program.path = copy;
    let started = timeout(PATIENCE, program.start()).await.unwrap();
    let mut running = started.unwrap_or_else(|error| panic!("{error}\n{}", printed(&folder)));
    assert_eq!(running.warnings, [""; 0]);
    let said = answer(&mut running).await;
    let expected = format!(
        "name: dc-test\nfolder: /\nids: {:?}\nfiles: Some(100)\nshadow: 13\n\
         another program: 1\na namespace: 1\na socket of its own: 97\na unix socket: 97\n\
         a port: ok\na thread: ok\n",
        [USER; 6]
    );
    assert_eq!(said, expected);
}

/// Whether this container lets anybody have another root.
fn has_views(warnings: &[String]) -> bool {
    let [warning] = warnings else {
        assert_eq!(warnings, [""; 0]);
        return true;
    };
    assert!(warning.starts_with("it is not kept from the files of this NAS: "));
    false
}

#[tokio::test]
async fn nothing_of_the_nas() {
    if !dcd_sys::is_root() {
        return;
    }
    let folder = Folder::new("view");
    for user in [account(Path::new("/"), USER), root()] {
        let mut program = program(&folder, "looks around");
        program.view = Some(folder.0.join("view"));
        program.user = user;
        let mut running = timeout(PATIENCE, program.start()).await.unwrap().unwrap();
        running.warnings.retain(|line| !line.contains("as root"));
        let has_view = has_views(&running.warnings);
        assert_eq!(running.etc.is_some(), has_view);
        let mut said = [0; 4096];
        let read = running.link.read(&mut said);
        let length = timeout(PATIENCE, read).await.unwrap().unwrap();
        let said = String::from_utf8_lossy(&said[..length]);
        assert!(said.ends_with(", [])\n"), "{said}");
        let shown = r#"(["dev", "etc", "proc"], ["hosts", "#;
        assert_eq!(said.starts_with(shown), has_view, "{said}");

        // The same folder, seen from elsewhere
        let given = folder.0.join("given");
        fs::create_dir_all(&given).unwrap();
        let open = File::open(&given).unwrap();
        let alone = crate::alone(&open, &given).ok().flatten();
        assert!(alone.is_some() || !has_view);
    }
}

fn printed(folder: &Folder) -> String {
    fs::read_to_string(folder.0.join("log")).unwrap_or_default()
}

/// QTS puts new files in the place of old ones, and one may be a link.
#[test]
fn files_that_are_kept_current() {
    let folder = Folder::new("etc");
    let (from, to) = (folder.0.join("from"), folder.0.join("to"));
    fs::create_dir_all(&from).unwrap();
    fs::create_dir_all(to.join("old")).unwrap();
    fs::write(from.join("hosts"), "one").unwrap();
    fs::write(from.join("shadow"), "secret").unwrap();
    fs::write(folder.0.join("names"), "nameserver 1").unwrap();
    std::os::unix::fs::symlink("../names", from.join("resolv.conf")).unwrap();
    let has = |name: &str| fs::read_to_string(to.join(name)).ok();
    let mut etc = Etc::new(&from, &to).unwrap();
    assert_eq!(fs::read_dir(&to).unwrap().count(), 2);
    assert_eq!(has("hosts").as_deref(), Some("one"));
    assert_eq!(has("resolv.conf").as_deref(), Some("nameserver 1"));
    let mode = |path: PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(to.clone()), mode(to.join("hosts"))), (0o755, 0o644));

    let before = fs::metadata(to.join("hosts")).unwrap().modified().unwrap();
    std::thread::sleep(Duration::from_millis(12));
    etc.refresh();
    assert_eq!(
        fs::metadata(to.join("hosts")).unwrap().modified().unwrap(),
        before
    );

    // Written anew, replaced, and gone
    fs::write(folder.0.join("names"), "nameserver 2").unwrap();
    fs::write(from.join("new"), "two").unwrap();
    fs::rename(from.join("new"), from.join("hosts")).unwrap();
    etc.refresh();
    assert_eq!(has("hosts").as_deref(), Some("two"));
    assert_eq!(has("resolv.conf").as_deref(), Some("nameserver 2"));
    fs::remove_file(from.join("resolv.conf")).unwrap();
    fs::write(from.join("localtime"), "TZif").unwrap();
    etc.refresh();
    assert_eq!(
        (has("resolv.conf"), has("localtime").as_deref()),
        (None, Some("TZif"))
    );
}

/// It would be somebody's files that it could read then.
#[tokio::test]
async fn a_number_that_is_taken() {
    if !dcd_sys::is_root() {
        return;
    }
    let folder = Folder::new("taken");
    let mut program = program(&folder, "tries");
    program.user = root();
    let mut running = timeout(PATIENCE, program.start()).await.unwrap().unwrap();
    assert_eq!(
        running.warnings,
        ["it runs as root without its rights: the user id 0 is taken"]
    );
    let said = answer(&mut running).await;
    assert!(said.contains("ids: [0, 0, 0, 0, 0, 0]\n"), "{said}");
    assert!(said.contains("another program: 1\n"), "{said}");
}

#[tokio::test]
async fn one_right_that_it_keeps() {
    if !dcd_sys::is_root() {
        return;
    }
    let folder = Folder::new("keeps");
    let mut program = program(&folder, "tries");
    program.keep = CapabilitySet::NET_BIND_SERVICE;
    // It is checked that it has this one and no other
    let mut running = timeout(PATIENCE, program.start()).await.unwrap().unwrap();
    assert!(answer(&mut running).await.contains("shadow: 13\n"));
    // Before Linux 4.3 it goes on without
    let is_told = running
        .warnings
        .iter()
        .any(|why| why.contains("below 1024"));
    assert_eq!(is_told, !dcd_sys::can_keep_rights());
    println!("the kernel can leave it a right: {}", !is_told);
}

#[tokio::test]
async fn one_that_does_not_begin() {
    let folder = Folder::new("ends");
    let error = program(&folder, "ends").start().await.unwrap_err();
    let gone = [io::ErrorKind::UnexpectedEof, io::ErrorKind::BrokenPipe];
    let gone = |error: &io::Error| {
        gone.contains(&error.kind()) || error.kind() == io::ErrorKind::ConnectionReset
    };
    assert!(gone(&error), "{error}");
    let error = program(&folder, "refuses").start().await.unwrap_err();
    assert_eq!(error.raw_os_error(), Some(22));
    let silent = program(&folder, "is silent");
    let waited = timeout(Duration::from_millis(300), silent.start()).await;
    assert!(waited.is_err());
    let mut missing = program(&folder, "");
    missing.path = folder.0.join("nothing");
    let error = missing.start().await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
}

#[test]
fn what_the_kernel_says() {
    if !dcd_sys::is_root() {
        return;
    }
    let folder = Folder::new("status");
    let program = program(&folder, "");
    let good = "Name:\tx\nUid:\t5\t5\t5\t5\nGid:\t5\t5\t5\t5\nGroups:\t \n\
                CapInh:\t0000000000000000\nCapPrm:\t0000000000000000\n\
                CapEff:\t0000000000000000\nCapBnd:\t0000000000000000\n\
                NoNewPrivs:\t1\nSeccomp:\t2\nSeccomp_filters:\t1\n";
    let check = |status: &str| {
        let result = program.check(status, Some(5), true);
        result.map_err(|error| error.to_string())
    };
    assert_eq!(check(good), Ok(()));
    // Before Linux 4.10
    assert_eq!(check(&good.replace("NoNewPrivs:\t1\n", "")), Ok(()));
    for (from, to, expected) in [
        ("Uid:\t5\t5", "Uid:\t5\t0", "it has Uid 5 0 5 5"),
        ("Gid:\t5\t5\t5\t5\n", "", "it has Gid "),
        ("Groups:\t ", "Groups:\t0 100 ", "it has Groups 0 100"),
        (
            "CapEff:\t0000000000000000",
            "CapEff:\t0000000000000400",
            "it has CapEff 0000000000000400",
        ),
        (
            "CapBnd:\t0000000000000000",
            "CapBnd:\t000001ffffffffff",
            "it has CapBnd 000001ffffffffff",
        ),
        (
            "CapInh:\t0000000000000000",
            "CapInh:\t0000000000000400",
            "it has CapInh 0000000000000400",
        ),
        ("NoNewPrivs:\t1", "NoNewPrivs:\t0", "it has NoNewPrivs 0"),
        ("Seccomp:\t2", "Seccomp:\t0", "it has Seccomp 0"),
    ] {
        assert_eq!(check(&good.replace(from, to)), Err(expected.to_owned()));
    }
    let without = good.replace("Seccomp:\t2", "Seccomp:\t0");
    assert!(program.check(&without, Some(5), false).is_ok());
}

/// Not a test by itself: dcd, which is about to be killed.
#[tokio::test]
#[ignore = "started by the next one"]
async fn a_parent() {
    let folder = Folder(PathBuf::from("/tmp"));
    let running = program(&folder, "hangs").start().await.unwrap();
    std::mem::forget(folder);
    println!("pid {}", running.child.id().unwrap());
    std::future::pending::<()>().await;
}

/// The program does nothing any more, so it cannot notice by itself.
#[test]
fn the_end_of_dcd() {
    let mut parent = Command::new(std::env::current_exe().unwrap());
    let arguments = [
        "--exact",
        "tests::start::a_parent",
        "--ignored",
        "--nocapture",
    ];
    parent.args(arguments).stdout(Stdio::piped());
    let mut parent = parent.spawn().unwrap();
    let mut lines = io::BufRead::lines(io::BufReader::new(parent.stdout.take().unwrap()));
    let pid = lines.find_map(|line| line.unwrap().split("pid ").nth(1)?.trim().parse().ok());
    let pid: u32 = pid.unwrap();
    assert!(dcd_sys::command_line(pid)[0] == "dc-test");
    parent.kill().unwrap();
    parent.wait().unwrap();
    let begun = Instant::now();
    // Nobody waits for it, but it has no command line any more
    while !dcd_sys::command_line(pid).is_empty() {
        assert!(begun.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test]
async fn it_goes_with_its_handle() {
    let folder = Folder::new("handle");
    let running = program(&folder, "hangs").start().await.unwrap();
    let pid = running.child.id().unwrap();
    assert!(!dcd_sys::command_line(pid).is_empty());
    drop(running);
    let begun = Instant::now();
    while !dcd_sys::command_line(pid).is_empty() {
        assert!(begun.elapsed() < PATIENCE);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // One that listens ends when the connection does
    let mut running = program(&folder, "waits").start().await.unwrap();
    drop(running.link);
    let status = timeout(PATIENCE, running.child.wait()).await.unwrap();
    assert!(status.unwrap().success());
}

/// The same with the other side in C++, which waits for the connection to end.
#[tokio::test]
#[ignore = "needs a program that includes dccommon/start.h, in $STARTED"]
async fn one_in_cpp() {
    let folder = Folder::new("cpp");
    let mut program = program(&folder, "");
    program.path = std::env::var_os("STARTED").unwrap().into();
    let started = timeout(PATIENCE, program.start()).await.unwrap();
    let mut running = started.unwrap_or_else(|error| panic!("{error}\n{}", printed(&folder)));
    assert_eq!(running.warnings, [""; 0]);
    drop(running.link);
    let status = timeout(PATIENCE, running.child.wait()).await.unwrap();
    assert!(status.unwrap().success());
    assert_eq!(printed(&folder), "");
}

/// Root without capabilities still owns most of a NAS. The program tries what
/// that is good for, once with the filter and once without: what is refused has
/// to be something that would work.
#[tokio::test]
#[ignore = "needs owner.cpp as a program, in $OWNER"]
async fn what_an_owner_could_do() {
    let owner = PathBuf::from(std::env::var_os("OWNER").unwrap());
    let run = async |name: &str, how: &str| {
        let folder = Folder::new(name);
        let place = folder.0.join("place");
        fs::create_dir(&place).unwrap();
        let mut program = program(&folder, "");
        program.path.clone_from(&owner);
        program.arguments = vec![place.into(), how.into()];
        (program.user, program.writes_files) = (root(), false);
        program.refused = &crate::FOR_OWNERS;
        let mut running = timeout(PATIENCE, program.start()).await.unwrap().unwrap();
        let status = timeout(PATIENCE, running.child.wait()).await.unwrap();
        (status.unwrap(), printed(&folder))
    };
    let lines = |text: &str| -> Vec<(String, i32)> {
        assert!(text.ends_with("\nend\n"), "{text}");
        let lines = text.lines().filter_map(|line| line.rsplit_once(": "));
        let lines = lines.map(|(name, errno)| (name.to_owned(), errno.parse().unwrap()));
        lines.collect()
    };

    let folder = Folder::new("owner without");
    let without = Command::new(&owner).arg(&folder.0).arg("without").output();
    let without = lines(&String::from_utf8(without.unwrap().stdout).unwrap());
    let (status, with) = run("owner", "").await;
    assert!(status.success(), "{status}: {with}");
    let with = lines(&with);
    assert_eq!(without.len(), with.len());
    // Without the filter these fail too: they need a capability, were asked with
    // nothing to do, or are not in every kernel. All others have to work, or it
    // would show nothing that they are refused
    let fails = [
        "a packet socket",
        "bpf",
        "chroot",
        "clone3",
        "delete_module",
        "execve",
        "execveat",
        "fchmodat2",
        "finit_module",
        "fsconfig",
        "fsmount",
        "fsopen",
        "fspick",
        "init_module",
        "io_uring_enter",
        "io_uring_register",
        "io_uring_setup",
        "migrate_pages",
        "mount",
        "mount_setattr",
        "move_mount",
        "move_pages",
        "mq_open",
        "mq_unlink",
        "name_to_handle_at",
        "open_by_handle_at",
        "perf_event_open",
        "pivot_root",
        "setns",
        "umount2",
        "userfaultfd",
    ];
    let mut allowed = Vec::new();
    for ((name, before), (same, now)) in without.iter().zip(&with) {
        assert_eq!(name, same);
        println!("{name}: {before} without, {now} with the filter");
        assert!(*before == 0 || fails.contains(&name.as_str()), "{name}");
        // Not permitted, no such call, no such family
        if name.starts_with("own: ") != (*now == 0) || ![0, 1, 9, 38, 97].contains(now) {
            allowed.push(name);
        }
    }
    assert_eq!(allowed, [""; 0]);

    for how in ["x32", "i386"] {
        let (status, printed) = run(how, how).await;
        assert_eq!(status.signal(), Some(31), "{how}: {status}, {printed}");
    }
    // It cannot send itself that signal there, and ends by another
    let (status, _) = run("abort", "abort").await;
    println!("abort: {status}");
    assert!(status.signal().is_some(), "{status}");
}

#[test]
fn numbers_of_accounts() {
    assert!(!is_free(0));
    assert!(is_free(USER));

    let folder = Folder::new("account");
    let path = folder.0.join("program");
    fs::write(&path, "").unwrap();
    let who = |mode| {
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        account(&path, USER)
    };
    let expected = |user: Option<u32>, why: Option<&str>| Account {
        user,
        why_root: why.map(str::to_owned),
    };
    if !dcd_sys::is_root() {
        assert_eq!(who(0o755), expected(None, None));
        return;
    }
    assert_eq!(who(0o755), expected(Some(USER), None));
    assert_eq!(
        who(0o750),
        expected(None, Some("only its owner can run it"))
    );
    assert_eq!(
        account(&path, 0),
        expected(None, Some("the user id 0 is taken"))
    );
}
