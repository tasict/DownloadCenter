use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use dcd_logs::log;
use serde::{Deserialize, Serialize};

use crate::backups::{Backups, beside};
use crate::files::beginning;
use crate::view::Last;

/// Lines of the log that go into the outcome of an update that failed.
const LOG_LINES: usize = 20;

/// What the next dcd has to know about the update, in `updates/state.json`.
/// Versions 1.x read and write it too.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct State {
    pub(crate) from: String,
    pub(crate) to: String,
    /// The backup that takes the place of the database.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) restore: String,
    pub(crate) started: i64,
}

impl State {
    pub(crate) fn path(data: &Path) -> PathBuf {
        data.join("updates/state.json")
    }

    fn read(data: &Path) -> io::Result<Option<State>> {
        let text = beginning(&State::path(data), 1 << 16)?;
        Ok(serde_json::from_slice(&text).ok())
    }
}

/// What the script is made of.
pub(crate) struct Script<'a> {
    pub(crate) root: &'a Path,
    pub(crate) data: &'a Path,
    pub(crate) package: &'a Path,
    pub(crate) from: &'a [u8],
    pub(crate) to: &'a [u8],
    pub(crate) restore: Option<&'a Path>,
    pub(crate) started: i64,
    /// The dcd that has to be gone before the database is touched.
    pub(crate) process: u32,
}

/// A value for the shell, which reads nothing in it as its own.
fn quoted(value: impl AsRef<OsStr>) -> Vec<u8> {
    let mut out = vec![b'\''];
    for byte in value.as_ref().as_bytes() {
        match byte {
            b'\'' => out.extend_from_slice(b"'\\''"),
            byte => out.push(*byte),
        }
    }
    out.push(b'\'');
    out
}

const HEAD: &str = r#"#!/bin/sh
# Written by dcd: installs a Download Center package, detached from dcd
umask 022
# dcd's own temporary folder is not the installer's
unset TMPDIR
cd /
exec >> {log} 2>&1
printf '%s update %s -> %s\n' "$(date '+%Y-%m-%d %H:%M:%S')" {from} {to}
{service} stop
"#;

/// Every step can fail, and the way out is always the database of before and a
/// running service.
const RESTORE: &str = r#"# Going back: a backup takes the place of the database
db={db}
aside={aside}
copy={copy}
gone() {
	i=0
	while grep -q bin/dcd "/proc/$1/cmdline" 2>/dev/null; do
		[ $i -lt 30 ] || return 1
		i=$((i + 1))
		sleep 1
	done
}
put_back() {
	[ -f "$aside" ] || return 1
	# Without a database the log beside it is still the one of the old database
	[ ! -f "$db" ] || rm -f "$db-wal" "$db-shm"
	mv -f "$aside" "$db" || return 1
	[ ! -f "$aside-wal" ] || mv -f "$aside-wal" "$db-wal"
}
give_up() {
	echo "$1, nothing is installed"
	rm -f "$copy"
	root=$(/sbin/getcfg DownloadCenter Install_Path -f /etc/config/qpkg.conf)
	[ -x "$root/DownloadCenter.sh" ] && "$root/DownloadCenter.sh" start
	rm -f {package}
	exit 1
}
gone {process} || give_up 'dcd does not stop'
rm -f "$copy"
(umask 077 && cp {restore} "$copy") || give_up 'the backup of the database cannot be copied'
mv "$db" "$aside" || give_up 'the database cannot be put aside'
if { [ ! -f "$db-wal" ] || mv "$db-wal" "$aside-wal"; } && rm -f "$db-shm" && mv "$copy" "$db"; then
	printf 'restored the database from %s\n' {name}
else
	put_back
	give_up 'the backup cannot take the place of the database'
fi
"#;

const INSTALL: &str = r#"sh {package}
rc=$?
echo "$(date '+%Y-%m-%d %H:%M:%S') installer exit code $rc"
root=$(/sbin/getcfg DownloadCenter Install_Path -f /etc/config/qpkg.conf)
"#;

/// The installer's exit code is the same when it unpacked nothing.
const CHECK: &str = r#"# The program that is there now decides which database it gets
if [ "$("$root/bin/dcd" version 2>/dev/null)" != {to} ]; then
	echo "that version is not installed, the database of before comes back"
	pid=$(cat {pid} 2>/dev/null)
	"$root/DownloadCenter.sh" stop
	gone "$pid" && put_back || echo "it cannot be put back, it is $aside"
fi
"#;

const TAIL: &str = r#"[ -x "$root/DownloadCenter.sh" ] && "$root/DownloadCenter.sh" start
rm -f {package}
"#;

impl Script<'_> {
    /// Stops the package, puts a backup in the place of the database when that
    /// is asked for, runs the installer and makes sure that the service runs
    /// again whatever happened.
    pub(crate) fn text(&self) -> Vec<u8> {
        let aside = Backups::new(self.data).replaced(self.started);
        let restore = self.restore.unwrap_or(Path::new(""));
        let values = [
            ("log", quoted(self.data.join("logs/update.log"))),
            ("from", quoted(OsStr::from_bytes(self.from))),
            ("to", quoted(OsStr::from_bytes(self.to))),
            ("service", quoted(self.root.join("DownloadCenter.sh"))),
            ("db", quoted(self.data.join("dc.db"))),
            ("copy", quoted(copy_of(self.data))),
            ("aside", quoted(aside)),
            ("pid", quoted(self.data.join("run/dcd.pid"))),
            ("process", self.process.to_string().into_bytes()),
            ("package", quoted(self.package)),
            ("name", quoted(restore.file_name().unwrap_or_default())),
            ("restore", quoted(restore)),
        ];
        let going_back = self.restore.is_some();
        let parts = [
            (HEAD, true),
            (RESTORE, going_back),
            (INSTALL, true),
            (CHECK, going_back),
            (TAIL, true),
        ];
        let mut out = Vec::new();
        for (part, _) in parts.into_iter().filter(|(_, wanted)| *wanted) {
            fill(&mut out, part, &values);
        }
        out
    }
}

/// Puts the values where their names stand between braces. What is no name
/// stays, as the shell has braces of its own; values are not looked into.
fn fill(out: &mut Vec<u8>, mut text: &str, values: &[(&str, Vec<u8>)]) {
    while let Some((before, rest)) = text.split_once('{') {
        out.extend_from_slice(before.as_bytes());
        let found = values.iter().find_map(|(name, value)| {
            let rest = rest.strip_prefix(name)?.strip_prefix('}')?;
            Some((value, rest))
        });
        text = match found {
            Some((value, rest)) => {
                out.extend_from_slice(value);
                rest
            }
            None => {
                out.push(b'{');
                rest
            }
        };
    }
    out.extend_from_slice(text.as_bytes());
}

/// Where a backup is copied to before it takes the place of the database.
fn copy_of(data: &Path) -> PathBuf {
    data.join("dc.db.restore")
}

/// Starts the script. It is not a child in any sense that matters: dcd ends
/// while it runs.
pub(crate) fn launch(script: &Path) -> io::Result<()> {
    Command::new("/bin/sh")
        .arg(script)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map(drop)
}

/// Undoes a going back that was cut off, by a power failure for example, after
/// a backup had taken the place of the database and before the other version
/// was there: this version would take that backup for its own database. Gives
/// back whether there was something to undo.
///
/// To be called with the folder `data` and the version that runs, under the
/// lock that keeps a second dcd away and before the database is opened.
pub fn recover(data: &Path, version: &str) -> io::Result<bool> {
    let state = match State::read(data) {
        Ok(Some(state)) => state,
        _ => return Ok(false),
    };
    if state.restore.is_empty() || state.from != version || state.to == version {
        return Ok(false);
    }
    let there = |path: &Path| fs::symlink_metadata(path).is_ok_and(|found| found.is_file());
    let remove = |path: &Path| match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    };
    let _ = fs::remove_file(copy_of(data));
    let db = data.join("dc.db");
    let aside = Backups::new(data).replaced(state.started);
    let (log, log_aside) = (beside(&db, "-wal"), beside(&aside, "-wal"));
    let mut undone = false;
    if there(&aside) {
        // Without a database the log beside it is still the one of the old
        // database
        if there(&db) {
            remove(&log)?;
            remove(&beside(&db, "-shm"))?;
        }
        fs::rename(&aside, &db)?;
        undone = true;
    }
    if there(&log_aside) && !there(&log) {
        fs::rename(&log_aside, &log)?;
        undone = true;
    }
    if undone {
        log!(
            "update: going back to {} was cut off, the database of before is back",
            state.to
        );
    }
    Ok(undone)
}

/// How the update went that this start completes, `None` when there was none.
/// The file goes with [`forget`], once this is stored.
pub(crate) fn outcome(data: &Path, version: &str, now: i64) -> Option<Last> {
    let state = State::read(data).ok()??;
    let ok = state.to == version;
    let mut last = Last {
        from: state.from,
        to: state.to,
        ok,
        restored: ok && !state.restore.is_empty(),
        at: now,
        log: String::new(),
    };
    if !ok {
        let end = dcd_logs::tail(&data.join("logs/update.log"), 64 << 10);
        let end = end.unwrap_or_default();
        let end = String::from_utf8_lossy(&end);
        let lines: Vec<&str> = end.trim_end_matches('\n').split('\n').collect();
        last.log = lines[lines.len().saturating_sub(LOG_LINES)..].join("\n");
    }
    Some(last)
}

pub(crate) fn forget(data: &Path) {
    let _ = fs::remove_file(State::path(data));
}
