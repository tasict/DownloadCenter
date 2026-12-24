//! The sandbox on a kernel, with the PHP of QTS and with a program that tries
//! what PHP cannot. It needs root with the rights of dcd, as in a container with
//! the capabilities SYS_ADMIN, NET_ADMIN and SYS_PTRACE and without a filter, and
//! a folder on a real file system for its files: `TMPDIR`. What cannot be tried is
//! skipped, and without the PHP of QTS that is a part of it.
//!
//! The executable is all parts of the play: the tests, the launcher
//! (`__phpbox`), a launcher that builds no sandbox (the same in a folder with a
//! file `careless`), the program in the sandbox (`/php/php`), and a dcd that is
//! killed (`parent`). An argument is a part of the names of the tests to run.

#![allow(unsafe_code, clippy::unwrap_used, reason = "these are tests")]

mod inside;
mod isolation;
mod launching;
mod limits;
mod network;
mod plugins;
mod site;
mod world;

use std::ffi::{OsStr, c_char, c_ulong, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use world::{Case, left_behind};

/// A run ends after 30 seconds, and a test has not more than two such ends.
const LONGEST: Duration = Duration::from_secs(70);

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().collect();
    match arguments.iter().map(|a| a.as_os_str()).collect::<Vec<_>>()[..] {
        [_, argument] if argument == "__phpbox" => {
            return if Path::new("careless").exists() {
                launching::careless()
            } else {
                dcd_phpbox::launcher()
            };
        }
        [name, ..] if name == "/php/php" => return inside::main(),
        [_, part, folder] if part == "parent" => return launching::parent(Path::new(folder)),
        _ => {}
    }
    // SAFETY: takes nothing
    if unsafe { geteuid() } != 0 {
        println!("not root, nothing checked");
        return ExitCode::SUCCESS;
    }
    let qts = Path::new("/usr/local/apache/bin/php").exists();
    let wanted = |name: &str| {
        let mut parts = arguments
            .iter()
            .skip(1)
            .filter_map(|a| OsStr::to_str(a))
            .peekable();
        parts.peek().is_none() || parts.any(|part| name.contains(part))
    };
    let able = can_isolate();
    if able {
        share_mounts().unwrap();
    }
    let groups: [(&str, bool, &[Case]); 7] = [
        ("refusing", true, launching::REFUSING),
        ("refusing", !able, launching::WITHOUT_RIGHTS),
        ("launching", able, launching::CASES),
        ("isolation", able, isolation::CASES),
        ("limits", able && qts, limits::CASES),
        ("network", able && qts, network::CASES),
        ("plugins", able && qts, plugins::CASES),
    ];
    let (mut done, mut failed) = (0, Vec::new());
    for (group, possible, cases) in groups {
        for (case, run) in cases {
            let name = format!("{group}::{case}");
            if !wanted(&name) {
                continue;
            }
            if !possible {
                println!("test {name} ... skipped");
                continue;
            }
            let start = Instant::now();
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let run = catch_unwind(AssertUnwindSafe(|| {
                let run = async { tokio::time::timeout(LONGEST, run()).await };
                runtime.block_on(run).expect("it takes too long");
            }));
            drop(runtime);
            let left = left_behind();
            let good = run.is_ok() && left.is_empty();
            let took = start.elapsed().as_millis();
            println!(
                "test {name} ... {} ({took} ms)",
                if good { "ok" } else { "FAILED" }
            );
            for what in left {
                println!("    left behind: {what}");
            }
            done += 1;
            if !good {
                failed.push(name);
            }
        }
    }
    println!("{done} run, {} failed {failed:?}", failed.len());
    ExitCode::from(u8::from(!failed.is_empty()))
}

/// Whether this process may do what dcd does as root.
fn can_isolate() -> bool {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|line| line.strip_prefix("CapEff:"));
    let rights = u64::from_str_radix(line.unwrap().trim(), 16).unwrap();
    const NET_ADMIN: u64 = 1 << 12;
    const SYS_PTRACE: u64 = 1 << 19;
    const SYS_ADMIN: u64 = 1 << 21;
    let needed = NET_ADMIN | SYS_PTRACE | SYS_ADMIN;
    rights & needed == needed
}

/// What is mounted here gets to the mounts of others by itself, as on a NAS and
/// not in a container: that is how a sandbox would leave something behind. The
/// others are those of this process only, so a test that fails harms nobody.
fn share_mounts() -> std::io::Result<()> {
    const NEW_MOUNTS: i32 = 0x2_0000;
    const SHARED_BELOW: u64 = 1 << 20 | 1 << 14;
    let none = std::ptr::null();
    // SAFETY: numbers, and pointers to nothing or to a string that stays; there
    // is one thread
    unsafe {
        if unshare(NEW_MOUNTS) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        dcd_sys::keep_mounts_here()?;
        if mount(none, c"/".as_ptr(), none, SHARED_BELOW as _, none.cast()) != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

unsafe extern "C" {
    fn geteuid() -> u32;
    fn unshare(what: i32) -> i32;
    fn mount(
        what: *const c_char,
        at: *const c_char,
        kind: *const c_char,
        flags: c_ulong,
        data: *const c_void,
    ) -> i32;
}
