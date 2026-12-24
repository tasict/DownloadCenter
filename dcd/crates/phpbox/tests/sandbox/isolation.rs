//! What a program in the sandbox can do that does not keep to PHP's rules.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::time::Duration;

use dcd_net::{Net, Roots};
use dcd_phpbox::{Runner, Sandbox};

use crate::world::{Folder, module, processes, query, run, settings, until_there_are};

crate::cases!(calls, files, itself, limits, authorities, from_outside);

/// A PHP that is this executable: `inside.rs` is what it does.
pub fn tree(folder: &Folder) -> PathBuf {
    let own = fs::read(std::env::current_exe().unwrap()).unwrap();
    for name in ["tree/bin/php", "tree/modules/curl.so"] {
        let file = folder.file(name, &own);
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    folder.path().join("tree")
}

async fn seen(what: &str) -> BTreeMap<String, String> {
    let folder = Folder::new();
    let sandbox = Sandbox::with(tree(&folder), settings(folder.path()));
    assert_eq!(sandbox.flaw().await, None);
    run(&sandbox, &module(&folder, ""), what).await
}

fn expected<const N: usize>(results: [(&str, &str); N]) -> BTreeMap<String, String> {
    let owned = |(name, result): (&str, &str)| (name.to_owned(), result.to_owned());
    results.into_iter().map(owned).collect()
}

async fn calls() {
    let (refused, unknown, family, not_for_this) = ("1", "38", "97", "25");
    let expected = expected([
        ("mount", refused),
        ("umount", refused),
        ("pivot_root", refused),
        ("chroot", refused),
        ("unshare users", refused),
        ("unshare files", refused),
        ("setns", refused),
        ("ptrace", refused),
        ("read memory", refused),
        ("write memory", refused),
        ("udp", refused),
        ("raw", refused),
        ("udp6", family),
        ("netlink", family),
        ("packet", family),
        ("unix", family),
        ("pair", refused),
        ("tcp", "ok"),
        ("bind", refused),
        ("bridge", not_for_this),
        ("io_uring_setup", unknown),
        ("clone3", unknown),
        ("bpf", refused),
        ("perf_event_open", refused),
        ("userfaultfd", refused),
        ("keyctl", refused),
        ("add_key", refused),
        ("fifo", refused),
        ("device", refused),
        ("personality", refused),
        ("host name", refused),
        ("become root", refused),
        ("new privileges", refused),
        ("kill", refused),
        ("getpid", "ok"),
        // The C library's word for every reason
        ("thread", "11"),
        ("process", refused),
    ]);
    assert_eq!(seen("calls").await, expected);
}

async fn files() {
    let seen = seen("files").await;
    let known = [
        "/dev",
        "/dev/null",
        "/dev/urandom",
        "/dev/zero",
        "/etc",
        "/etc/ssl",
        "/etc/ssl/certs",
        "/host",
        "/host/addon.php",
        "/host/common.php",
        "/host/dlm.php",
        "/host/probe.php",
        "/php",
        "/php/curl.so",
        "/php/php",
        "/plugin",
        "/plugin/search.php",
        "/tmp",
        "/usr",
        "/usr/lib",
        "/usr/lib/locale",
        "/usr/lib/locale/locale-archive",
    ];
    let unknown: Vec<_> = seen["all"]
        .lines()
        .filter(|path| !known.contains(path))
        .collect();
    assert!(unknown.is_empty(), "{unknown:?}");
    let (missing, denied, read_only) = ("2", "13", "30");
    for (what, result) in &seen {
        let expected = match what.as_str() {
            "all" => continue,
            "write /tmp/new" | "copy a program" => "ok",
            "run a program" => denied,
            what if what.starts_with("read ") => missing,
            _ => read_only,
        };
        assert_eq!(result, expected, "{what}");
    }
}

/// Only what dcd gives it, also when dcd or a library forgot to say that a file
/// is not for other programs.
async fn itself() {
    let forgotten = fs::File::open("/etc/hosts").unwrap();
    // SAFETY: a new number for an open file, closed below
    let forgotten = unsafe { dup(forgotten.as_raw_fd()) };
    assert!(forgotten > 4);
    let seen = seen("itself").await;
    // SAFETY: nobody else knows the number
    drop(unsafe { OwnedFd::from_raw_fd(forgotten) });
    let mut environment: Vec<_> = seen["environment"].lines().collect();
    environment.sort_unstable();
    assert_eq!(
        environment,
        [
            "HOME=/tmp",
            "LD_LIBRARY_PATH=/lib",
            "PATH=/nonexistent",
            "TMPDIR=/tmp",
            "http_proxy=http://127.0.0.1:3128",
            "https_proxy=http://127.0.0.1:3128",
        ]
    );
    let arguments = &seen["arguments"];
    assert!(
        arguments.starts_with("/php/php\n-n\n-d\nextension_dir=/php\n"),
        "{arguments}"
    );
    assert!(arguments.ends_with("\n-f\n/host/dlm.php"), "{arguments}");
    assert_eq!(seen["folder"], "/plugin");
    assert_eq!(seen["open"], "0 1 2 3");
    assert_eq!(seen["pid"], "1");
}

unsafe extern "C" {
    fn dup(fd: i32) -> i32;
}

async fn limits() {
    let expected = expected([
        ("little memory", "ok"),
        ("much memory", "12"),
        ("files", "24"),
        ("big file", "27"),
    ]);
    assert_eq!(seen("limits").await, expected);
}

/// The list of the package is there for every plugin and put together once.
async fn authorities() {
    let folder = Folder::new();
    let list = include_str!("../../../../../shared/certs/cacert.pem");
    let listed = list.matches("BEGIN CERTIFICATE").count();
    let list = folder.file("list.pem", list);
    let mut settings = settings(folder.path());
    settings.net = Net::new(Roots::load(&list));
    let sandbox = Sandbox::with(tree(&folder), settings);
    let plugin = module(&folder, "");
    let merged = folder.path().join("phpbox/cacert.pem");
    let mut stamps = BTreeSet::new();
    for _ in 0..10 {
        let seen = run(&sandbox, &plugin, "authorities").await;
        let count: usize = seen["count"].parse().unwrap();
        assert!(count >= listed && listed > 100, "{count} of {listed}");
        let about = fs::metadata(&merged).unwrap();
        stamps.insert((about.ino(), about.mtime(), about.mtime_nsec()));
    }
    assert_eq!(stamps.len(), 1);
}

/// The kernel's view of the process, without the code that dcd looks at it with.
async fn from_outside() {
    let folder = Folder::new();
    let sandbox = Sandbox::with(tree(&folder), settings(folder.path()));
    sandbox.check().await.unwrap();
    until_there_are(0).await;
    let mut search = sandbox.search(module(&folder, ""), query("sleep"));
    let look = async {
        until_there_are(1).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let process = processes()[0];
        let read = |name| fs::read_to_string(format!("/proc/{process}/{name}")).unwrap();
        let root = fs::read_dir(format!("/proc/{process}/root")).unwrap();
        let root = root.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        (read("status"), read("mountinfo"), root.collect::<Vec<_>>())
    };
    let (status, mounts, mut root) = tokio::select! {
        _ = &mut search => panic!("it does not end by itself"),
        seen = look => seen,
    };
    let field = |name: &str| {
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        line.unwrap().trim_start_matches(':').trim().to_owned()
    };
    for name in ["CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb"] {
        assert_eq!(field(name), "0000000000000000", "{name}");
    }
    assert_eq!(field("Groups"), "");
    assert_eq!(field("NoNewPrivs"), "1");
    assert_eq!(field("Seccomp"), "2");
    assert!(field("NSpid").ends_with("\t1"), "{status}");
    assert!(!mounts.contains(" - proc "), "{mounts}");
    root.sort();
    assert_eq!(root, ["dev", "etc", "host", "php", "plugin", "tmp", "usr"]);
}
