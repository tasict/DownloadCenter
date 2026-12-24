use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, Stdio};

use super::vectors::{bytes, cases};
use super::*;
use crate::script::Script;

/// The script version 1.5.1 writes for an update without going back.
pub(super) fn old_script(root: &Path, data: &Path, package: &Path, from: &str, to: &str) -> String {
    let quoted = |path: &Path| format!("'{}'", path.to_str().unwrap().replace('\'', "'\\''"));
    let case = &cases("installer-script")[0];
    let text = String::from_utf8(bytes(case.output.as_ref().unwrap())).unwrap();
    assert_eq!(case.input["restore"], "");
    let old = |name: &str| case.input[name].as_str().unwrap().to_owned();
    text.replace(&format!("'{}'", old("package")), &quoted(package))
        .replace(
            &format!("'{}/logs/update.log'", old("data")),
            &quoted(&data.join("logs/update.log")),
        )
        .replace(
            &format!("'{}/DownloadCenter.sh'", old("root")),
            &quoted(&root.join("DownloadCenter.sh")),
        )
        .replace(
            &format!("'{}' '{}'", old("from"), old("to")),
            &format!("'{from}' '{to}'"),
        )
}

/// Every script of version 1.5.1: the same byte for byte when no database is
/// restored. When one is, its lines are all there in the same order, except for
/// the three that did the restoring without looking at what came of it.
#[test]
fn scripts_of_the_old_version() {
    let (mut same, mut restoring) = (0, 0);
    for case in cases("installer-script") {
        let value = |name: &str| bytes(&case.input[name]);
        let (root, data) = (value("root"), value("data"));
        let (package, restore) = (value("package"), value("restore"));
        let path = |bytes: &[u8]| PathBuf::from(std::ffi::OsStr::from_bytes(bytes));
        let restore = (!restore.is_empty()).then(|| path(&restore));
        let text = Script {
            root: &path(&root),
            data: &path(&data),
            package: &path(&package),
            from: &value("from"),
            to: &value("to"),
            restore: restore.as_deref(),
            started: case.input["started"].as_i64().unwrap(),
            process: 77,
        };
        let text = text.text();
        let old = bytes(case.output.as_ref().unwrap());
        if restore.is_none() {
            assert!(
                text == old,
                "{}: {}",
                case.name,
                String::from_utf8_lossy(&text)
            );
            same += 1;
            continue;
        }
        restoring += 1;
        let new: Vec<&[u8]> = text.split(|b| *b == b'\n').collect();
        let mut at = 0;
        let mut gone = Vec::new();
        for line in old.split(|b| *b == b'\n') {
            match new[at..].iter().position(|found| *found == line) {
                Some(found) => at += found + 1,
                None => gone.push(String::from_utf8_lossy(line).into_owned()),
            }
        }
        let starts: Vec<&str> = gone.iter().map(|line| &line[..4]).collect();
        assert_eq!(starts, ["mv '", "rm -", "cp '"], "{}: {gone:?}", case.name);
        assert_eq!(at, new.len(), "{}", case.name);
    }
    assert_eq!((same, restoring), (29, 5));
}

/// The installation a script works on, with programs that note what they do or
/// fail on demand in the place of the NAS's.
struct Stage {
    folder: Folder,
    root: PathBuf,
    data: PathBuf,
}

/// What is wrong with a program the script calls: `n` counts its calls.
#[derive(Debug)]
enum Fault<'a> {
    None,
    /// The call fails and does nothing.
    Fails(&'a str, u32),
    /// The disk fills up while the backup is copied.
    Full,
    /// The power goes off before the call.
    Before(&'a str, u32),
    /// The power goes off right after it.
    After(&'a str, u32),
}

fn program(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("#!/bin/sh\n{text}")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A package that installs 1.5.1 and starts it, as the real one does.
const GOOD: &str = r#"printf '#!/bin/sh\necho 1.5.1\n' > "$ROOT/bin/dcd"
echo 'installed' >> "$CALLS"
cat "$ROOT/data/dc.db" >> "$CALLS"
echo 'changed by 1.5.1' > "$ROOT/data/dc.db"
exit 10
"#;

impl Stage {
    fn new(package: &str) -> Stage {
        let folder = Folder::new();
        let root = folder.0.join("Download'Center");
        let data = root.join("data");
        for name in ["backups", "logs", "run", "updates"] {
            fs::create_dir_all(data.join(name)).unwrap();
        }
        let stage = Stage { folder, root, data };
        stage.write("dc.db", "now\n");
        stage.write("dc.db-wal", "log of now\n");
        stage.write("dc.db-shm", "index of now\n");
        stage.write("backups/dc-1.5.1-s2-5.db", "then\n");
        stage.write("run/dcd.pid", "0\n");
        program(&stage.root.join("bin/dcd"), "echo 2.0.0\n");
        program(
            &stage.root.join("DownloadCenter.sh"),
            "echo \"service $1\" >> \"$CALLS\"\n",
        );
        program(&stage.package(), package);
        program(
            &stage.folder.0.join("sbin/getcfg"),
            "[ \"$*\" = 'DownloadCenter Install_Path -f /etc/config/qpkg.conf' ] && echo \"$ROOT\"\n",
        );
        program(&stage.folder.0.join("bin/sleep"), "");
        stage
    }

    fn package(&self) -> PathBuf {
        self.data.join("updates/DownloadCenter_1.5.1_x86_64.qpkg")
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.data.join(name), text).unwrap();
    }

    fn read(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.data.join(name)).ok()
    }

    fn calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.folder.0.join("calls")).unwrap_or_default();
        calls.lines().map(str::to_owned).collect()
    }

    fn log(&self) -> String {
        self.read("logs/update.log").unwrap()
    }

    /// Runs the script for going back from 2.0.0 to 1.5.1.
    fn run(&self, process: u32, fault: &Fault<'_>) {
        let restore = self.data.join("backups/dc-1.5.1-s2-5.db");
        let state = json!({ "from": "2.0.0", "to": "1.5.1", "restore": restore, "started": 9 });
        self.write("updates/state.json", &state.to_string());
        let script = Script {
            root: &self.root,
            data: &self.data,
            package: &self.package(),
            from: b"2.0.0",
            to: b"1.5.1",
            restore: Some(&restore),
            started: 9,
            process,
        };
        let text = String::from_utf8(script.text()).unwrap();
        // The only program of the NAS it names with its path
        assert_eq!(text.matches("/sbin/").count(), 2);
        let sbin = self.folder.0.join("sbin").display().to_string();
        let sbin = format!("'{}'/", sbin.replace('\'', "'\\''"));
        let path = self.data.join("updates/run.sh");
        fs::write(&path, text.replace("/sbin/", &sbin)).unwrap();
        let (name, count, act) = match fault {
            Fault::None => ("", 0, ""),
            Fault::Fails(name, count) => (*name, *count, "exit 1"),
            Fault::Full => ("cp", 1, "head -c 2 \"$1\" > \"$2\"; exit 1"),
            Fault::Before(name, count) => (*name, *count, "kill -9 $PPID; exit 1"),
            Fault::After(name, count) => {
                (*name, *count, "\"$0.real\" \"$@\"; kill -9 $PPID; exit 1")
            }
        };
        if !name.is_empty() {
            let stub = self.folder.0.join("bin").join(name);
            let real = format!("exec /bin/{name} \"$@\"\n");
            program(&stub.with_extension("real"), &real);
            let text = format!(
                "n=$(($(cat \"$0.count\" 2>/dev/null || echo 0) + 1))\necho $n > \"$0.count\"\n\
                 [ $n -eq {count} ] && {{ {act}; }}\nexec \"$0.real\" \"$@\"\n"
            );
            program(&stub, &text);
        }
        let programs = format!("{}:/usr/bin:/bin", self.folder.0.join("bin").display());
        let ended = Command::new("/bin/sh")
            .arg(&path)
            .env("PATH", programs)
            .env("ROOT", &self.root)
            .env("CALLS", self.folder.0.join("calls"))
            .status()
            .unwrap();
        let cut_off = matches!(fault, Fault::Before(..) | Fault::After(..));
        assert_eq!(ended.code().is_none(), cut_off, "{ended:?} {}", self.log());
    }

    /// The database of before is there with its log, and nothing else of the
    /// going back.
    fn has_the_old_database(&self, what: &str) {
        let log = self.log();
        assert_eq!(
            self.read("dc.db").as_deref(),
            Some("now\n"),
            "{what}: {log}"
        );
        let wal = self.read("dc.db-wal");
        assert_eq!(wal.as_deref(), Some("log of now\n"), "{what}: {log}");
        assert_eq!(
            names(&self.data.join("backups")),
            ["dc-1.5.1-s2-5.db"],
            "{what}"
        );
        assert!(self.read("dc.db.restore").is_none(), "{what}");
    }
}

#[test]
fn going_back() {
    let stage = Stage::new(GOOD);
    stage.run(0, &Fault::None);
    // The other version was given its own database, and what it wrote stays
    assert_eq!(
        stage.calls(),
        ["service stop", "installed", "then", "service start"]
    );
    assert_eq!(stage.read("dc.db").unwrap(), "changed by 1.5.1\n");
    assert_eq!(
        (stage.read("dc.db-wal"), stage.read("dc.db-shm")),
        (None, None)
    );
    assert_eq!(stage.read("backups/dc-replaced-9.db").unwrap(), "now\n");
    assert_eq!(
        stage.read("backups/dc-replaced-9.db-wal").unwrap(),
        "log of now\n"
    );
    assert_eq!(stage.read("backups/dc-1.5.1-s2-5.db").unwrap(), "then\n");
    let mode = fs::metadata(stage.data.join("dc.db"))
        .unwrap()
        .permissions();
    assert_eq!(mode.mode() & 0o777, 0o600);
    assert!(!stage.package().exists());
    let log = stage.log();
    assert!(log.contains(" update 2.0.0 -> 1.5.1\n"), "{log}");
    assert!(log.contains("restored the database from dc-1.5.1-s2-5.db\n"));
    assert!(log.contains(" installer exit code 10\n"), "{log}");
    // 1.5.1 is the one that starts now; nothing is undone
    assert!(!recover(&stage.data, "1.5.1").unwrap());
    // After a clean stop there is no log
    let stage = Stage::new(GOOD);
    for name in ["dc.db-wal", "dc.db-shm"] {
        fs::remove_file(stage.data.join(name)).unwrap();
    }
    stage.run(0, &Fault::None);
    assert_eq!(stage.calls()[2], "then");
    assert_eq!(
        names(&stage.data.join("backups")),
        ["dc-1.5.1-s2-5.db", "dc-replaced-9.db"]
    );
}

/// The installer ends with the same code whether it worked or not, so the
/// program that is there decides.
#[test]
fn an_installer_that_fails() {
    for package in [
        "exit 1\n",
        "echo 'Installation Abort.'\nexit 10\n",
        // Cut off in the middle, with 2.0.0 started again by somebody
        "rm \"$ROOT/bin/dcd\"\nexit 10\n",
        "echo 'upgraded again' > \"$ROOT/data/dc.db\"\necho x > \"$ROOT/data/dc.db-wal\"\nexit 0\n",
    ] {
        let stage = Stage::new(package);
        stage.run(0, &Fault::None);
        stage.has_the_old_database(package);
        let calls = ["service stop", "service stop", "service start"];
        assert_eq!(stage.calls(), calls, "{package}");
        assert!(stage.log().contains("that version is not installed"));
        assert!(!stage.package().exists());
        assert!(!recover(&stage.data, "2.0.0").unwrap());
    }
}

/// Whatever step fails, the database of before is back and the service runs.
#[test]
fn steps_that_fail() {
    for fault in [
        Fault::Fails("cp", 1),
        Fault::Full,
        Fault::Fails("mv", 1),
        Fault::Fails("mv", 2),
        Fault::Fails("mv", 3),
    ] {
        let stage = Stage::new(GOOD);
        stage.run(0, &fault);
        let what = format!("{fault:?}");
        stage.has_the_old_database(&what);
        assert_eq!(stage.calls(), ["service stop", "service start"], "{what}");
        assert!(stage.log().contains(", nothing is installed\n"), "{what}");
        assert!(!stage.package().exists());
    }
    // A backup that is gone
    let stage = Stage::new(GOOD);
    fs::remove_file(stage.data.join("backups/dc-1.5.1-s2-5.db")).unwrap();
    stage.run(0, &Fault::None);
    stage.write("backups/dc-1.5.1-s2-5.db", "");
    stage.has_the_old_database("no backup");
    // Putting it back can fail too: the next start does it
    for count in [4, 5] {
        let stage = Stage::new("exit 1\n");
        stage.run(0, &Fault::Fails("mv", count));
        assert!(
            stage.log().contains("it cannot be put back"),
            "{}",
            stage.log()
        );
        assert_eq!(stage.calls().last().unwrap(), "service start");
        assert!(recover(&stage.data, "2.0.0").unwrap());
        stage.has_the_old_database("put back later");
    }
}

/// The power goes off at any moment before the other version is there: the
/// next start has the database of before.
#[test]
fn power_that_goes_off() {
    let mut undone = 0;
    for (name, count) in [
        ("cp", 1),
        ("mv", 1),
        ("mv", 2),
        ("rm", 1),
        ("rm", 2),
        ("mv", 3),
    ] {
        for fault in [Fault::Before(name, count), Fault::After(name, count)] {
            let stage = Stage::new(GOOD);
            stage.run(0, &fault);
            undone += u32::from(recover(&stage.data, "2.0.0").unwrap());
            stage.has_the_old_database(&format!("{name} {count}"));
            assert!(!recover(&stage.data, "2.0.0").unwrap());
        }
    }
    assert_eq!(undone, 7);
    // While an installer runs that has not got far
    for (count, package) in [(4, "exit 1\n"), (5, "exit 1\n")] {
        for fault in [Fault::Before("mv", count), Fault::After("mv", count)] {
            let stage = Stage::new(package);
            stage.run(0, &fault);
            recover(&stage.data, "2.0.0").unwrap();
            stage.has_the_old_database("while putting back");
        }
    }
}

/// Only what was cut off is undone.
#[test]
fn nothing_to_undo() {
    let stage = Stage::new(GOOD);
    assert!(!recover(&stage.data, "2.0.0").unwrap());
    stage.write("backups/dc-replaced-9.db", "older\n");
    for state in [
        "{",
        "{}",
        r#"{"from":"2.0.0","to":"2.1.0","started":9}"#,
        r#"{"from":"1.9.0","to":"1.5.1","restore":"/x.db","started":9}"#,
        r#"{"from":"2.0.0","to":"2.0.0","restore":"/x.db","started":9}"#,
        r#"{"from":"2.0.0","to":"1.5.1","restore":"/x.db","started":8}"#,
    ] {
        stage.write("updates/state.json", state);
        assert!(!recover(&stage.data, "2.0.0").unwrap(), "{state}");
        assert_eq!(stage.read("dc.db").unwrap(), "now\n");
    }
}

/// A state that was cut off or written over does no harm.
#[test]
fn damaged_states() {
    let stage = Stage::new(GOOD);
    let state = br#"{"from":"2.0.0","to":"1.5.1","restore":"/x.db","started":9}"#;
    vectors::damaged(&[state.to_vec()], 3000, |text| {
        fs::write(stage.data.join("updates/state.json"), text).unwrap();
        // No database was put aside, so there is none to bring back
        assert!(!recover(&stage.data, "2.0.0").unwrap());
    });
    assert_eq!(stage.read("dc.db").unwrap(), "now\n");
    assert_eq!(stage.read("dc.db-wal").unwrap(), "log of now\n");
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The database is not touched while a dcd has it open.
#[test]
fn a_service_that_does_not_stop() {
    let stage = Stage::new(GOOD);
    let running = stage.folder.0.join("other/bin/dcd");
    program(&running, "while :; do /bin/sleep 1; done\n");
    let child = Command::new(&running).stdin(Stdio::null()).spawn().unwrap();
    let running = Running(child);
    let id = running.0.id();
    let until = Instant::now() + Duration::from_secs(5);
    while !fs::read(format!("/proc/{id}/cmdline"))
        .unwrap()
        .ends_with(b"bin/dcd\0")
    {
        assert!(Instant::now() < until);
    }
    stage.run(id, &Fault::None);
    stage.has_the_old_database("running");
    assert!(stage.read("dc.db-shm").is_some());
    assert_eq!(stage.calls(), ["service stop", "service start"]);
    assert!(
        stage
            .log()
            .contains("dcd does not stop, nothing is installed\n")
    );
    // The same when the failed installer has left one running
    let stage = Stage::new("exit 1\n");
    stage.write("run/dcd.pid", &format!("{id}\n"));
    stage.run(0, &Fault::None);
    assert_eq!(stage.read("dc.db").unwrap(), "then\n");
    assert!(stage.log().contains("it cannot be put back, it is "));
    drop(running);
    assert!(recover(&stage.data, "2.0.0").unwrap());
    stage.has_the_old_database("later");
    // Another program that got the number of the old dcd does not matter
    let stage = Stage::new(GOOD);
    stage.run(std::process::id(), &Fault::None);
    assert_eq!(stage.calls().len(), 4);
}

/// None of the values is read as the shell's own.
#[test]
fn values_are_values() {
    let folder = Folder::new();
    let mark = folder.0.join("PWNED");
    let evil = format!(
        "$(touch PWNED)`touch PWNED`'\"\n; touch PWNED {{to}} {}",
        "\\"
    );
    let evil_path = folder.0.join(evil.replace('/', ""));
    for restore in [None, Some(evil_path.join("dc-1.0.0-s1-1.db"))] {
        let script = Script {
            root: &evil_path,
            data: &evil_path.join("data"),
            package: &evil_path.join("p.qpkg"),
            from: evil.as_bytes(),
            to: evil.as_bytes(),
            restore: restore.as_deref(),
            started: 1,
            process: 0,
        };
        fs::create_dir_all(evil_path.join("data/logs")).unwrap();
        let path = folder.0.join("run.sh");
        let text = script.text();
        let text = String::from_utf8(text).unwrap().replace("/sbin/", "/none/");
        fs::write(&path, text.replace("cd /\n", "")).unwrap();
        let ended = Command::new("/bin/sh")
            .arg(&path)
            .current_dir(&folder.0)
            .output();
        assert_eq!(ended.unwrap().stderr, b"");
        assert!(!mark.exists());
        let log = fs::read_to_string(evil_path.join("data/logs/update.log")).unwrap();
        assert!(
            log.contains(&format!(" update {evil} -> {evil}\n")),
            "{log}"
        );
    }
}
