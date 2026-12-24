//! Whether the official package runs, and stopping it.

use std::fs;
use std::os::unix::fs::symlink;
use std::time::Duration;

use dcd_auth::{Kind, Principal};

use super::nas::Nas;
use super::world::{Bt, Ground, World};
use crate::Refused;
use crate::service::{ended, is_running};

const DAEMON: &str = "/usr/sbin/dsd\0-d\0";

#[test]
fn a_program_is_known_by_its_name() {
    let nas = Nas::default();
    for (command, is_it) in [
        (DAEMON, true),
        ("dsd", true),
        ("/usr/sbin/dsd2\0", false),
        ("/bin/sh\0/usr/sbin/dsd\0", false),
        ("", false),
    ] {
        nas.write("proc/77/cmdline", command);
        assert_eq!(is_running(&nas.root), is_it, "{command:?}");
    }
    nas.remove("proc/77/cmdline");
    nas.write("proc/sys/cmdline", DAEMON);
    assert!(!is_running(&nas.root));
}

async fn stop(world: &World) -> Result<bool, Refused> {
    let by = Principal::pretend("admin", true, Kind::Person);
    world.importer.stop_official(by.admin().unwrap()).await
}

fn refused(why: &str) -> Result<bool, Refused> {
    Err(Refused::NotStopped(why.to_owned()))
}

async fn running() -> Option<World> {
    let ground = Ground::new()?;
    for folder in ["bin", "opt"] {
        fs::create_dir_all(ground.nas.path(folder)).unwrap();
    }
    symlink("/bin/sh", ground.nas.path("bin/sh")).unwrap();
    ground.nas.write("proc/77/cmdline", DAEMON);
    Some(ground.world(Bt::Up).await)
}

/// Writes down how it was called, and does that.
fn program(does: &str) -> String {
    format!("#!/bin/sh\nat=${{0%/*/*}}\necho \"${{0##*/}} $*\" >> \"$at/state/calls\"\n{does}\n")
}

#[tokio::test(flavor = "multi_thread")]
async fn the_official_package_is_stopped_and_turned_off() {
    let Some(world) = running().await else { return };
    let does = r#"[ "$1" != stop ] || rm "$at/proc/77/cmdline""#;
    world.nas.program("sbin/qpkg_service", &program(does));
    assert_eq!(stop(&world).await, Ok(false));
    let calls = world.nas.calls();
    let calls: Vec<_> = calls.iter().filter(|c| c.starts_with("qpkg")).collect();
    let want = ["stop", "disable"].map(|word| format!("qpkg_service {word} DownloadStation"));
    assert_eq!(calls, [&want[0], &want[1]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_package_that_the_system_cannot_stop() {
    let Some(world) = running().await else { return };
    let nas = &world.nas;
    let no_script =
        "The official Download Station service script was not found. Disable it in App Center";
    assert_eq!(stop(&world).await, refused(no_script));

    nas.program("sbin/qpkg_service", &program("exit 1"));
    nas.program("sbin/setcfg", &program(""));
    nas.program("opt/dsd.sh", &program("echo no; echo more >&2; exit 3"));
    nas.setting("DownloadStation", "Shell", "/opt/dsd.sh");
    let Err(Refused::NotStopped(why)) = stop(&world).await else {
        panic!("it was stopped");
    };
    let begin = "Failed to stop the official Download Station: exit status 3 ";
    assert!(why.starts_with(begin) && why.contains("no"), "{why}");
    assert!(!nas.calls().iter().any(|call| call.starts_with("setcfg")));

    nas.program("opt/dsd.sh", &program(r#"rm "$at/proc/77/cmdline""#));
    assert_eq!(stop(&world).await, Ok(false));
    let calls = nas.calls();
    let last = calls.iter().rev().find(|call| !call.starts_with("getcfg"));
    let want = "setcfg DownloadStation Enable FALSE -f /etc/config/qpkg.conf";
    assert_eq!(last.unwrap(), want);
}

#[tokio::test(start_paused = true)]
async fn it_takes_its_time_to_end() {
    let nas = Nas::default();
    nas.write("proc/77/cmdline", DAEMON);
    let root = nas.root.clone();
    let wait = async || {
        let start = tokio::time::Instant::now();
        (ended(&root).await, start.elapsed().as_secs())
    };
    assert_eq!(wait().await, (false, 30));
    let ends = async {
        tokio::time::sleep(Duration::from_millis(3500)).await;
        nas.remove("proc/77/cmdline");
    };
    assert_eq!(tokio::join!(wait(), ends).0, (true, 4));
    assert_eq!(wait().await, (true, 0));
}
