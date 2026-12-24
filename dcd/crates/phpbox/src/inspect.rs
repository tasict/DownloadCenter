//! Looks at a sandbox from the NAS, before PHP is told what to do. What the
//! launcher believes to have done does not count here, only what the kernel says
//! about the process.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::Duration;

use tokio::time::sleep;

use crate::config::Config;
use crate::launcher::{FILE_SIZE, NAMESPACES, OPEN_FILES};

/// What is wrong with a sandbox. For tests and people who port this to another
/// NAS: whoever uses Download Center only gets to know that something is.
pub(crate) type Flaw = &'static str;

/// While PHP starts it has its libraries open, for a moment each.
const TRIES: u32 = 500;
const PAUSE: Duration = Duration::from_millis(20);

pub(crate) async fn inspect(process: u32, config: &Config) -> Result<(), Flaw> {
    let read = |name: &str| fs::read_to_string(format!("/proc/{process}/{name}"));
    status(&read("status").unwrap_or_default(), config.user)?;
    limits(&read("limits").unwrap_or_default(), config)?;
    namespaces(process)?;
    mounts(&read("mountinfo").unwrap_or_default(), config)?;
    for _ in 0..TRIES {
        // Without any it has ended
        if descriptors(process).map_err(|_| "process")? {
            return Ok(());
        }
        sleep(PAUSE).await;
    }
    Err("descriptors")
}

/// The user, and what the process may do besides being it.
pub(crate) fn status(status: &str, user: u32) -> Result<(), Flaw> {
    let field = |name: &str| {
        let line = status.lines().find_map(|line| line.strip_prefix(name))?;
        Some(line.strip_prefix(':')?.trim())
    };
    let ids = format!("{user}\t{user}\t{user}\t{user}");
    let none = |name| field(name).is_some_and(|set| set.bytes().all(|digit| digit == b'0'));
    if field("Uid") != Some(&ids) || field("Gid") != Some(&ids) {
        return Err("user");
    }
    if field("Groups") != Some("") {
        return Err("groups");
    }
    if !["CapInh", "CapPrm", "CapEff", "CapBnd"]
        .into_iter()
        .all(none)
    {
        return Err("capabilities");
    }
    // Kernels before 4.10 have no such line. They do not let a process without
    // rights have a filter unless this is set
    if !matches!(field("NoNewPrivs"), None | Some("1")) {
        return Err("privileges");
    }
    if field("Seccomp") != Some("2") {
        return Err("filter");
    }
    Ok(())
}

pub(crate) fn limits(limits: &str, config: &Config) -> Result<(), Flaw> {
    let is = |name: &str, soft: u64, hard: u64| {
        let line = limits.lines().find_map(|line| line.strip_prefix(name));
        let mut values = line.unwrap_or_default().split_whitespace();
        let mut next = || values.next()?.parse::<u64>().ok();
        (next(), next()) == (Some(soft), Some(hard))
    };
    let all = is("Max address space", config.memory, config.memory)
        && is("Max processes", 1, 1)
        && is("Max open files", OPEN_FILES, OPEN_FILES)
        && is("Max file size", FILE_SIZE, FILE_SIZE)
        && is("Max core file size", 0, 0)
        && is("Max cpu time", config.seconds, config.seconds + 2);
    all.then_some(()).ok_or("limits")
}

fn namespaces(process: u32) -> Result<(), Flaw> {
    let own = NAMESPACES.into_iter().all(|name| {
        let of = |process: &str| fs::read_link(format!("/proc/{process}/ns/{name}"));
        match (of(&process.to_string()), of("self")) {
            (Ok(its), Ok(ours)) => its != ours,
            _ => false,
        }
    });
    own.then_some(()).ok_or("namespaces")
}

/// Nothing is mounted there but what the configuration says, and only `/tmp`
/// can be written to.
pub(crate) fn mounts(mounts: &str, config: &Config) -> Result<(), Flaw> {
    let of = |program| {
        let shown = config.shown.iter().filter(move |s| s.program == program);
        shown.map(|shown| shown.at.as_path())
    };
    let devices = ["/dev/null", "/dev/zero", "/dev/urandom"].map(Path::new);
    let programs: BTreeSet<&Path> = of(true).collect();
    let mut expected: BTreeSet<&Path> = of(false).chain(programs.iter().copied()).collect();
    expected.extend(devices);
    expected.extend(["/", "/tmp"].map(Path::new));
    if config.authorities.is_some() {
        expected.insert(Path::new(crate::php::CACERT));
    }

    let mut seen = BTreeSet::new();
    for line in mounts.lines() {
        let mut fields = line.split(' ').skip(4);
        let (Some(at), Some(options)) = (fields.next(), fields.next()) else {
            return Err("mounts");
        };
        let at = Path::new(at);
        let has = |option| options.split(',').any(|o| o == option);
        let fits = has("nosuid")
            && has("ro") != (at == Path::new("/tmp"))
            && has("noexec") != programs.contains(at)
            && has("nodev") != devices.contains(&at);
        if !fits || !seen.insert(at) {
            return Err("mounts");
        }
    }
    (seen == expected).then_some(()).ok_or("mounts")
}

/// Whether PHP has nothing open but what it was given and files that are in the
/// sandbox only: it keeps the one it runs open.
fn descriptors(process: u32) -> io::Result<bool> {
    let own = fs::metadata(format!("/proc/{process}/root/host"))?.dev();
    let given = ["0", "1", "2", "3"].map(OsString::from);
    let mut missing = given.len();
    for entry in fs::read_dir(format!("/proc/{process}/fd"))? {
        let entry = entry?;
        if given.contains(&entry.file_name()) {
            missing -= 1;
        } else if !fs::metadata(entry.path()).is_ok_and(|about| about.dev() == own) {
            return Ok(false);
        }
    }
    Ok(missing == 0)
}
