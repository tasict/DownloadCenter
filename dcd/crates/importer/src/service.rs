//! The official package itself: whether it runs, and stopping it.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use dcd_logs::log;
use dcd_qts::run;
use tokio::time::sleep;

use crate::{PACKAGE, Setup};

/// Its daemon.
const DAEMON: &str = "dsd";
const PACKAGES: &str = "/etc/config/qpkg.conf";
const SERVICE: &str = "/sbin/qpkg_service";
const SETCFG: &str = "/sbin/setcfg";
/// Its service script, where the list of packages does not say it.
const SCRIPTS: [&str; 2] = ["/etc/init.d/dsd.sh", "/etc/init.d/DownloadStation.sh"];

const STOPPING: Duration = Duration::from_secs(90);
const TURNING_OFF: Duration = Duration::from_secs(30);
/// It ends some time after it was told to: seconds.
const ENDING: usize = 30;

/// Whether its daemon runs, and could write to the same files.
pub(crate) fn is_running(root: &Path) -> bool {
    let Ok(processes) = fs::read_dir(root.join("proc")) else {
        return false;
    };
    processes
        .flatten()
        .filter(|entry| entry.file_name().as_bytes()[0].is_ascii_digit())
        .any(|entry| is_daemon(&entry.path().join("cmdline")))
}

fn is_daemon(command: &Path) -> bool {
    let mut read = Vec::new();
    let file = File::open(command);
    // Its beginning is enough
    if file
        .and_then(|file| file.take(4096).read_to_end(&mut read))
        .is_err()
    {
        return false;
    }
    let program = read.split(|byte| *byte == 0).next().unwrap_or_default();
    Path::new(OsStr::from_bytes(program)).file_name() == Some(OsStr::new(DAEMON))
}

/// Stops the official package and turns it off, as App Center does: it does not
/// start again with the NAS and go on with tasks that were taken over. The
/// error is for the administrator.
pub(crate) async fn stop(setup: &Setup) -> Result<(), String> {
    let service = setup.path(SERVICE);
    if is_file(&service) {
        for (action, limit) in [("stop", STOPPING), ("disable", TURNING_OFF)] {
            if let Err(why) = tell(&service, &[action, PACKAGE], limit).await {
                log!("importer: qpkg_service {action}: {why}");
            }
        }
    }
    if is_running(&setup.root) {
        stop_by_script(setup).await?;
    }
    if ended(&setup.root).await {
        Ok(())
    } else {
        Err("The official Download Station is still running. Disable it in App Center".to_owned())
    }
}

/// Waits for the daemon to end. Says whether it did.
pub(crate) async fn ended(root: &Path) -> bool {
    for _ in 0..ENDING {
        if !is_running(root) {
            return true;
        }
        sleep(Duration::from_secs(1)).await;
    }
    false
}

async fn stop_by_script(setup: &Setup) -> Result<(), String> {
    let script = script(setup).await.ok_or(
        "The official Download Station service script was not found. Disable it in App Center",
    )?;
    let script = script.to_string_lossy();
    tell(&setup.path("/bin/sh"), &[&script, "stop"], STOPPING)
        .await
        .map_err(|why| format!("Failed to stop the official Download Station: {why}"))?;
    let off = [PACKAGE, "Enable", "FALSE", "-f", PACKAGES];
    if let Err(why) = tell(&setup.path(SETCFG), &off, TURNING_OFF).await {
        log!("importer: setcfg: {why}");
    }
    Ok(())
}

async fn script(setup: &Setup) -> Option<PathBuf> {
    let named = setup
        .qts
        .setting(PACKAGE, "Shell", Some(PACKAGES), "")
        .await;
    let scripts = [&*named].into_iter().chain(SCRIPTS);
    scripts
        .filter(|script| !script.is_empty())
        .map(|script| setup.path(script))
        .find(|script| is_file(script))
}

fn is_file(path: &Path) -> bool {
    path.metadata().is_ok_and(|about| !about.is_dir())
}

/// Runs a program. The error says how it ended, and what it said.
async fn tell(program: &Path, args: &[&str], limit: Duration) -> Result<(), String> {
    let output = run(program, args, limit).await;
    let output = output.map_err(|why| why.to_string())?;
    match output.status {
        Some(0) => Ok(()),
        Some(status) => {
            let said = format!("exit status {status} {}", output.text().trim());
            Err(said.trim_end().to_owned())
        }
        None => Err("it was ended by a signal".to_owned()),
    }
}
