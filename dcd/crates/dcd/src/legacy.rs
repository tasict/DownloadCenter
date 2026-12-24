//! What earlier versions left behind. Up to 1.4.5 Download Center could answer
//! the programs made for the official Download Station, and up to 0.9.0 aria2
//! did the downloads.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dcd_api::Api;
use dcd_logs::log;
use dcd_store::{Batch, Store};
use dcd_sys::{alive, command_line};
use rustix::process::{Pid, Signal, kill_process};

/// Where the NAS's web server looks for the official package.
pub const QDOWNLOAD: &str = "/home/httpd/cgi-bin/Qdownload";
/// When those programs were cut off, in Unix time.
const REMOVED: &str = "v4_removed";

/// Gives the address of the official package back to the NAS, and says whether
/// this package had it. The link only goes when it leads to this package's
/// `v4web`: one that leads elsewhere stays, and so does a real folder. `v4web`
/// itself goes in any case.
pub fn give_back(root: &Path, link: &Path) -> bool {
    let web = root.join("v4web");
    let mut removed = false;
    // An error: it is no link, or there is none
    if fs::read_link(link).is_ok_and(|target| clean(&target) == clean(&web)) {
        match fs::remove_file(link) {
            Ok(()) => {
                log!(
                    "removed {}: the Download Station API is no longer served",
                    link.display()
                );
                removed = true;
            }
            Err(error) => log!("could not remove {}: {error}", link.display()),
        }
    }
    // Of a link only the link itself
    let gone = match web.symlink_metadata() {
        Err(_) => Ok(()),
        Ok(found) if found.is_dir() => fs::remove_dir_all(&web),
        Ok(_) => fs::remove_file(&web),
    };
    if let Err(error) = gone {
        log!("could not remove {}: {error}", web.display());
    }
    removed
}

/// Without `.` and repeated slashes, and with `..` taken by its letters.
fn clean(path: &Path) -> std::path::PathBuf {
    std::path::absolute(path)
        .unwrap_or_else(|_: io::Error| path.to_owned())
        .components()
        .collect()
}

/// Whether the settings of 1.4.5 or before had it turned on.
pub async fn takeover_was_on(store: &Store) -> bool {
    #[derive(Default)]
    struct Config {
        v4_takeover: bool,
    }
    dcd_compat::json_fields!(Config { v4_takeover });

    let row = store.read(|db| db.setting("config")).await;
    let mut config = Config::default();
    if let Ok(Some(row)) = row {
        // What cannot be read was not turned on
        let _ = dcd_compat::json::decode(row.as_bytes(), &mut config);
    }
    config.v4_takeover
}

/// Writes down when it ended, once, and says whether it ever was on.
pub async fn note_removal(store: &Store, was_on: bool) -> bool {
    let noted = store.read(|db| db.meta(REMOVED)).await;
    if noted.is_ok_and(|noted| noted.is_some_and(|noted| !noted.is_empty())) {
        return true;
    }
    if !was_on {
        return false;
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |now| now.as_secs());
    let mut batch = Batch::new();
    batch.set_meta(REMOVED, now.to_string());
    if let Err(error) = store.write(batch).await {
        log!("the end of the Download Station API is not written down: {error}");
    }
    true
}

/// The page tells administrators once.
pub fn tell(api: &mut Api) {
    api.tell_admins(REMOVED, |_, _| true.into());
}

/// aria2 outlived the daemon that had started it, and an update of the package
/// leaves files that the new one does not have.
pub fn remove_aria2(root: &Path, data: &Path) {
    let pid_file = data.join("run/aria2.pid");
    let pid = fs::read_to_string(&pid_file).unwrap_or_default();
    // The number can belong to another program by now
    let is_aria2 = |pid: &u32| {
        let program = command_line(*pid).into_iter().next().unwrap_or_default();
        Path::new(&program).file_name() == Some(OsStr::new("aria2c"))
    };
    if let Some(pid) = pid.trim().parse().ok().filter(is_aria2) {
        log!("stopping aria2c (pid {pid}) left by an earlier version");
        end(pid, Duration::from_secs(5));
    }
    let left = ["aria2.conf", "aria2.secret", "aria2_port", "aria2.dht"];
    let left = left.into_iter().chain(["logs/aria2.log", "logs/aria2.out"]);
    let left = left.map(|name| data.join(name));
    for path in left.chain([pid_file, root.join("bin/aria2c")]) {
        let _ = fs::remove_file(path);
    }
}

/// Asks a program to end, and ends it when it does not.
fn end(pid: u32, patience: Duration) {
    const STEP: Duration = Duration::from_millis(100);
    let Some(process) = pid.try_into().ok().and_then(Pid::from_raw) else {
        return;
    };
    let _ = kill_process(process, Signal::TERM);
    let mut left = patience;
    while alive(pid) && !left.is_zero() {
        sleep(STEP);
        left = left.saturating_sub(STEP);
    }
    if alive(pid) {
        let _ = kill_process(process, Signal::KILL);
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::os::unix::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    use super::*;
    use crate::run_files::tests::Scratch;

    /// A package as 1.4.5 left it, and where the link is.
    fn installed(name: &str) -> (Scratch, PathBuf, PathBuf) {
        let scratch = Scratch::new(name);
        let root = scratch.join("DownloadCenter");
        fs::create_dir_all(root.join("v4web")).unwrap();
        for name in ["ds.cgi", "dsReq.cgi", "qdownloadindex.cgi"] {
            symlink("../bin/dcd", root.join("v4web").join(name)).unwrap();
        }
        fs::create_dir(scratch.join("cgi-bin")).unwrap();
        let link = scratch.join("cgi-bin/Qdownload");
        (scratch, root, link)
    }

    fn is_gone(path: &Path) -> bool {
        path.symlink_metadata().is_err()
    }

    #[test]
    fn our_own_link_goes() {
        let (_scratch, root, link) = installed("own-link");
        symlink(root.join("v4web/"), &link).unwrap();
        assert!(give_back(&root, &link));
        assert!(is_gone(&link) && is_gone(&root.join("v4web")) && root.is_dir());
        assert!(!give_back(&root, &link), "a second time");
    }

    #[test]
    fn a_link_elsewhere_stays() {
        let (scratch, root, link) = installed("other-link");
        let official = scratch.join("official");
        fs::create_dir(&official).unwrap();
        symlink(&official, &link).unwrap();
        assert!(!give_back(&root, &link));
        assert_eq!(fs::read_link(&link).unwrap(), official);
        assert!(is_gone(&root.join("v4web")));
    }

    #[test]
    #[ignore = "plays another program"]
    fn another_program() {
        sleep(Duration::from_secs(60));
    }

    #[test]
    fn aria2_ends_and_nobody_else() {
        let scratch = Scratch::new("aria2");
        let (root, data) = (scratch.join("package"), scratch.join("package/data"));
        for (name, is_aria2) in [("aria2c", true), ("aria2c-other", false)] {
            for folder in ["bin", "data/run", "data/logs"] {
                fs::create_dir_all(root.join(folder)).unwrap();
            }
            let mut program = Command::new(std::env::current_exe().unwrap())
                .arg0(root.join("bin").join(name))
                .args(["--exact", "legacy::tests::another_program", "--ignored"])
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let left = ["bin/aria2c", "data/aria2.secret", "data/logs/aria2.log"];
            for path in left {
                fs::write(root.join(path), "x").unwrap();
            }
            fs::write(data.join("dc.db"), "x").unwrap();
            fs::write(data.join("run/aria2.pid"), format!("{}\n", program.id())).unwrap();
            // Until it is started it has the name of this one
            while command_line(program.id())
                .first()
                .is_none_or(|first| Path::new(first).file_name() != Some(OsStr::new(name)))
            {
                sleep(Duration::from_millis(5));
            }
            let (ended, waiting) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut killed = program.try_wait().unwrap();
                for _ in 0..if is_aria2 { 500 } else { 20 } {
                    if killed.is_some() {
                        break;
                    }
                    sleep(Duration::from_millis(10));
                    killed = program.try_wait().unwrap();
                }
                if killed.is_none() {
                    program.kill().unwrap();
                    program.wait().unwrap();
                }
                ended.send(killed.is_some()).unwrap();
            });
            remove_aria2(&root, &data);
            assert_eq!(waiting.recv().unwrap(), is_aria2, "{name}");
            assert!(left.iter().all(|path| is_gone(&root.join(path))));
            assert!(is_gone(&data.join("run/aria2.pid")) && data.join("dc.db").exists());
        }
        // Most have nothing of it
        remove_aria2(&root, &data);
    }

    #[test]
    fn a_real_folder_stays() {
        let (_scratch, root, link) = installed("real-folder");
        fs::create_dir(&link).unwrap();
        fs::write(link.join("ds.cgi"), "x").unwrap();
        assert!(!give_back(&root, &link));
        assert!(link.join("ds.cgi").exists());
        assert!(is_gone(&root.join("v4web")));
    }

    #[test]
    fn nothing_there() {
        let (_scratch, root, link) = installed("nothing");
        fs::remove_dir_all(root.join("v4web")).unwrap();
        assert!(!give_back(&root, &link));
        assert!(is_gone(&link) && is_gone(&root.join("v4web")));
    }

    #[test]
    fn where_a_link_leads_is_not_touched() {
        let (scratch, root, link) = installed("web-link");
        let elsewhere = scratch.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::write(elsewhere.join("file"), "x").unwrap();
        fs::remove_dir_all(root.join("v4web")).unwrap();
        symlink(&elsewhere, root.join("v4web")).unwrap();
        give_back(&root, &link);
        assert!(is_gone(&root.join("v4web")));
        assert!(elsewhere.join("file").exists());
    }

    #[tokio::test]
    async fn the_end_is_noted_once() {
        let scratch = Scratch::new("noted");
        let store = Store::open(&scratch.join("dc.db")).unwrap();
        let save = async |text: &str| {
            let mut batch = Batch::new();
            batch.set_setting("config", text);
            store.write(batch).await.unwrap();
        };
        let noted = async || store.read(|db| db.meta(REMOVED)).await.unwrap();

        assert!(!takeover_was_on(&store).await);
        assert!(!note_removal(&store, false).await);
        save(r#"{"v4_takeover":false,"temp_dir":"/share/Download"}"#).await;
        assert!(!takeover_was_on(&store).await);
        assert_eq!(noted().await, None);

        save(r#"{"v4_takeover":true}"#).await;
        assert!(takeover_was_on(&store).await);
        assert!(note_removal(&store, true).await);
        let first = noted().await;
        assert!(first.is_some());
        // The settings are stored without it from now on
        save("{}").await;
        assert!(!takeover_was_on(&store).await);
        assert!(note_removal(&store, false).await);
        assert_eq!(noted().await, first);
        store.close();
    }
}
