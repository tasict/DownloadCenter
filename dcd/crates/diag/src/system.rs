//! What the export says of the NAS: versions and numbers, the entries of the
//! service script in the system log, and whether the kernel ended one of our
//! programs for lack of memory.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dcd_compat::text::lossy;
use dcd_sys::LocalTime;
use rusqlite::{Connection, OpenFlags};

use crate::Facts;

const EVENTS: &str = "etc/logs/event.log";
const KERNEL: &str = "etc/logs/kmsg";
const PATIENCE: Duration = Duration::from_secs(5);

/// `2026-12-23 14:05:09`
pub(crate) fn stamp(time: LocalTime) -> String {
    let LocalTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
        ..
    } = time;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

/// The newest entries of the service script in QTS's system log. Those of the
/// notifications, which begin with `[Download Center]`, name tasks.
pub(crate) fn events(root: &Path) -> String {
    let file = root.join(EVENTS);
    let nothing = if !file.is_file() {
        "no QTS system log"
    } else {
        match read_events(&file) {
            Ok(lines) if lines.is_empty() => "no [DownloadCenter] entries",
            Ok(lines) => return lines,
            Err(_) => "the QTS system log cannot be read",
        }
    };
    // A line without a time would be left out
    format!("{} ({nothing})\n", stamp(LocalTime::now()))
}

fn read_events(file: &Path) -> rusqlite::Result<String> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(file, flags)?;
    db.busy_timeout(PATIENCE)?;
    // Some keep years of it, and there is no index
    let mut query = db.prepare(
        "SELECT event_timet, event_type, event_desc FROM NASLOG_EVENT
         WHERE event_id > (SELECT max(event_id) FROM NASLOG_EVENT) - 200000
           AND event_desc LIKE '[DownloadCenter]%'
         ORDER BY event_id DESC LIMIT 200",
    )?;
    let mut lines = query
        .query_map((), |row| {
            let time = u64::try_from(row.get::<_, i64>(0)?).unwrap_or(0);
            let time = UNIX_EPOCH.checked_add(Duration::from_secs(time));
            let level = match row.get(1)? {
                0 => "info",
                1 => "warning",
                2 => "error",
                _ => "",
            };
            let time = stamp(time.unwrap_or(UNIX_EPOCH).into());
            Ok(format!("{time} {level} {}\n", row.get::<_, String>(2)?))
        })?
        // One that is no text costs only itself
        .flatten()
        .collect::<Vec<_>>();
    lines.sort_unstable();
    Ok(lines.concat())
}

/// The lines of the kernel about our programs and a lack of memory, from QTS's
/// copy of its log and from what it has itself, never more of them.
pub(crate) async fn kernel(root: &Path) -> String {
    let now = stamp(LocalTime::now());
    let mut found = Vec::new();
    if let Ok(log) = dcd_logs::tail(&root.join(KERNEL), 4 << 20) {
        found.extend(
            lossy(&log)
                .lines()
                .filter(|l| is_ours(l))
                .map(str::to_owned),
        );
    }
    let program = root.join("bin/dmesg");
    if let Ok(said) = dcd_qts::run(&program, &[], PATIENCE).await {
        // These have no time on the clock: they are shown as of now
        let text = lossy(&said.stdout).into_owned();
        let lines = text.lines().filter(|line| is_ours(line));
        found.extend(lines.map(|line| format!("{now} dmesg: {}", line.trim())));
    }
    if found.is_empty() {
        return format!("{now} (no out-of-memory lines about Download Center)\n");
    }
    let from = found.len().saturating_sub(100);
    found[from..].join("\n") + "\n"
}

fn is_ours(line: &str) -> bool {
    const MEMORY: [&str; 5] = [
        "out of memory",
        "oom-kill",
        "oom_reaper",
        "killed process",
        "invoked oom",
    ];
    let line = line.to_ascii_lowercase();
    let mut words = line.split(|c: char| !(c.is_ascii_alphanumeric() || "-_".contains(c)));
    MEMORY.iter().any(|text| line.contains(text))
        && words.any(|word| ["dcd", "dc-dl", "dc-bt"].contains(&word))
}

/// The state of the NAS and of the package, in versions and numbers.
pub(crate) async fn summary(
    root: &Path,
    package: &Path,
    data: &Path,
    started: SystemTime,
    facts: &Facts,
    tasks: &BTreeMap<String, usize>,
) -> String {
    let mut text = String::new();
    let mut say = |line: std::fmt::Arguments<'_>| {
        let _ = writeln!(text, "{line}");
    };
    let read = |path: &Path| match fs::read(path) {
        Ok(content) => lossy(&content).trim().to_owned(),
        Err(_) => "(none)".to_owned(),
    };
    let now = LocalTime::now();
    let (sign, offset) = (
        if now.offset < 0 { '-' } else { '+' },
        now.offset.abs() / 60,
    );
    let zone = format!("{sign}{:02}{:02}", offset / 60, offset % 60);
    let version = facts.version;
    say(format_args!(
        "Download Center {version}, diagnostic export of {} {zone}",
        stamp(now)
    ));
    say(format_args!(
        "Architecture: {} (package {}, kernel {})",
        std::env::consts::ARCH,
        read(&package.join("bin/arch")),
        read(&root.join("proc/sys/kernel/osrelease"))
    ));
    let system = if read(&root.join("proc/mounts")).contains(" zfs ") {
        "QuTS hero (ZFS volumes)"
    } else {
        "QTS"
    };
    let settings = read(&root.join("etc/config/uLinux.conf"));
    let platform = read(&root.join("etc/platform.conf"));
    let of_system = |key| setting(&settings, Some("System"), key);
    say(format_args!(
        "System: {system} {} build {}",
        of_system("Version"),
        of_system("Build Number")
    ));
    let model = setting(&platform, None, "DISPLAY_NAME");
    say(format_args!("Model: {model} ({})", of_system("Model")));
    let memory = read(&root.join("proc/meminfo"));
    let mib = |key| {
        let kib = memory.lines().find_map(|line| line.strip_prefix(key));
        let kib = kib.and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok());
        kib.unwrap_or(0) >> 10
    };
    say(format_args!(
        "Memory: {} MiB, {} MiB available; memory profile {}",
        mib("MemTotal:"),
        mib("MemAvailable:"),
        facts.memory_profile
    ));
    let run = data.join("run");
    say(format_args!(
        "dcd: pid {}, running since {}; pid file {}, ready {}",
        std::process::id(),
        stamp(started.into()),
        read(&run.join("dcd.pid")),
        read(&run.join("ready"))
    ));
    say(format_args!("Watchdog: {}", read(&run.join("watchdog"))));
    let crash = fs::metadata(data.join("logs/dcd.log.crash")).and_then(|m| m.modified());
    match crash {
        Ok(time) => say(format_args!(
            "Last time dcd did not stop cleanly: before {}",
            stamp(time.into())
        )),
        Err(_) => say(format_args!(
            "Last time dcd did not stop cleanly: none recorded"
        )),
    }
    for (name, state) in &facts.engines {
        let version = version_of(&package.join("bin").join(name)).await;
        let memory = memory_of(root, name);
        say(format_args!("{name}: {version}, {state}{memory}"));
    }
    let tasks: Vec<_> = tasks
        .iter()
        .map(|(state, n)| format!("{state} {n}"))
        .collect();
    let tasks = if tasks.is_empty() {
        "none".to_owned()
    } else {
        tasks.join(", ")
    };
    say(format_args!("Tasks: {tasks}"));
    say(format_args!(
        "Task history: {} days (older log lines are left out of this export)",
        facts.history_days
    ));
    text
}

/// What an engine, a child of this process, has in memory. The parts of files
/// it has mapped count as well, for the torrent engine up to all it touched:
/// a cache that the NAS takes back when something else needs the memory.
fn memory_of(root: &Path, name: &str) -> String {
    let parent = std::process::id().to_string();
    let processes = fs::read_dir(root.join("proc")).into_iter().flatten();
    let statuses = processes
        .flatten()
        .filter_map(|process| fs::read_to_string(process.path().join("status")).ok());
    for status in statuses {
        let field = |key: &str| {
            let rest = status.lines().find_map(|line| line.strip_prefix(key))?;
            rest.split_whitespace().next()
        };
        if field("Name:") != Some(name) || field("PPid:") != Some(&parent) {
            continue;
        }
        let mib = |key| {
            field(key)
                .and_then(|kib| kib.parse::<u64>().ok())
                .unwrap_or(0)
                >> 10
        };
        return format!(
            "; {} MiB of memory, and {} MiB of files it has open (a cache the NAS can take back)",
            mib("RssAnon:"),
            mib("RssFile:")
        );
    }
    String::new()
}

async fn version_of(program: &Path) -> String {
    match dcd_qts::run(program, &["--version"], PATIENCE).await {
        Ok(said) if said.success() => {
            let text = lossy(&said.stdout);
            text.trim().lines().next().unwrap_or_default().to_owned()
        }
        _ if program.exists() => "no answer".to_owned(),
        _ => "not installed".to_owned(),
    }
}

/// A value of a settings file, from one section or wherever it is.
fn setting<'a>(file: &'a str, section: Option<&str>, key: &str) -> &'a str {
    let mut is_inside = section.is_none();
    for line in file.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[') {
            let name = name.trim_end_matches(']');
            is_inside = section.is_none_or(|section| section.eq_ignore_ascii_case(name));
        } else if is_inside
            && let Some((name, value)) = line.split_once('=')
            && name.trim().eq_ignore_ascii_case(key)
        {
            return value.trim();
        }
    }
    ""
}
