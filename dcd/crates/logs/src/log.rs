use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use rustix::fs::FileType;

use crate::dedup::{Dedup, Stamp, clean};
use crate::files::{MAX, beside, options};

/// How much may wait for the disk. More is counted and not kept: a disk that
/// stands still must not take the memory of the NAS.
const MAX_WAITING: usize = 1 << 20;
/// The longest message.
const MAX_MESSAGE: usize = 64 << 10;

/// Where the lines go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Output {
    /// The standard error output. When that is the file at this path, as the
    /// service script starts dcd, the file is rotated, and standard output and
    /// standard error move on to the new one: what the program writes when it
    /// crashes is in the same file.
    Stderr(PathBuf),
    /// A file that is opened here.
    File(PathBuf),
}

/// dcd's log. Copies write to the same one.
///
/// Writing hands the message over and returns; a slow disk is not waited for.
/// `close`, or dropping the last copy, writes what is still waiting.
#[derive(Clone)]
pub struct Log(Arc<Handle>);

/// What the copies share. The thread has only the inside, so this goes with the
/// last of them.
struct Handle(Arc<Shared>);

struct Shared {
    /// Held only to put messages in or to take them out.
    queue: Mutex<Queue>,
    /// Something was put into the queue, or taken out.
    changed: Condvar,
    /// Held while writing to the file.
    writer: Mutex<Writer>,
}

#[derive(Default)]
struct Queue {
    waiting: Vec<(SystemTime, String)>,
    bytes: usize,
    dropped: u64,
    /// The thread has taken messages out and is writing them.
    busy: bool,
    /// The thread is to write what there is and end.
    closing: bool,
    /// There is no thread: whoever writes does it alone.
    direct: bool,
}

impl Log {
    /// A log with lines that start with `stamp`. Its file is private (0600),
    /// and rotated when it is larger than 2 MiB.
    pub fn new(output: Output, stamp: Stamp) -> io::Result<Log> {
        Log::with_max(output, stamp, MAX)
    }

    pub(crate) fn with_max(output: Output, stamp: Stamp, max: u64) -> io::Result<Log> {
        let (path, file) = match output {
            Output::Stderr(path) => (path, None),
            Output::File(path) => {
                let file = open(&path)?;
                (path, Some(file))
            }
        };
        let shared = Arc::new(Shared {
            queue: Mutex::default(),
            changed: Condvar::new(),
            writer: Mutex::new(Writer {
                path,
                file,
                max,
                dedup: Dedup::new(stamp),
            }),
        });
        let inside = shared.clone();
        let started = thread::Builder::new()
            .name("log".into())
            .spawn(move || inside.run());
        lock(&shared.queue).direct = started.is_err();
        Ok(Log(Arc::new(Handle(shared))))
    }

    /// Writes a message as one entry.
    pub fn write(&self, message: fmt::Arguments<'_>) {
        let mut text = clean(&message.to_string());
        if text.len() > MAX_MESSAGE {
            text.truncate(text.floor_char_boundary(MAX_MESSAGE));
            text.push_str(" …");
        }
        let shared = self.shared();
        let mut queue = lock(&shared.queue);
        let now = SystemTime::now();
        if queue.direct {
            drop(queue);
            lock(&shared.writer).write(vec![(now, text)], 0, true);
            return;
        }
        if queue.bytes + text.len() > MAX_WAITING {
            queue.dropped += 1;
        } else {
            queue.bytes += text.len();
            queue.waiting.push((now, text));
        }
        drop(queue);
        shared.changed.notify_all();
    }

    /// Waits until everything written so far is in the file, at most this long,
    /// and says whether it is.
    pub fn flush(&self, patience: Duration) -> bool {
        self.shared().wait(patience, |q| {
            q.waiting.is_empty() && !q.busy && q.dropped == 0
        })
    }

    /// The last thing before the process ends: writes what waits and the count
    /// of a repeated message, and says whether that was done in this time.
    /// Messages after it are written at once, by whoever has them.
    pub fn close(&self, patience: Duration) -> bool {
        self.shared().close(patience)
    }

    /// Starts a new file now and keeps the old one as `.1`, whatever its size.
    /// Nothing happens when the output is not the file.
    pub fn rotate(&self) {
        lock(&self.shared().writer).rotate();
    }

    /// Whether the output is the file at its path, not a terminal or a pipe.
    pub fn is_file(&self) -> bool {
        lock(&self.shared().writer)
            .status()
            .is_some_and(|s| s.at_path)
    }

    fn shared(&self) -> &Shared {
        &self.0.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.0.close(Duration::from_secs(5));
    }
}

impl Shared {
    fn wait(&self, patience: Duration, done: impl Fn(&Queue) -> bool) -> bool {
        let queue = lock(&self.queue);
        let result = self
            .changed
            .wait_timeout_while(queue, patience, |q| !done(q));
        let (queue, _) = result.unwrap_or_else(PoisonError::into_inner);
        done(&queue)
    }

    fn close(&self, patience: Duration) -> bool {
        lock(&self.queue).closing = true;
        self.changed.notify_all();
        self.wait(patience, |q| q.direct)
    }

    /// The thread that writes.
    fn run(&self) {
        /// However the thread ends, nobody goes on putting messages where no
        /// one takes them out.
        struct End<'a>(&'a Shared);
        impl Drop for End<'_> {
            fn drop(&mut self) {
                lock(&self.0.queue).direct = true;
                self.0.changed.notify_all();
            }
        }
        let _end = End(self);
        // When the count of a repeated message is to be written
        let mut due: Option<Instant> = None;
        loop {
            let mut queue = lock(&self.queue);
            let mut over = false;
            while queue.waiting.is_empty() && queue.dropped == 0 && !queue.closing && !over {
                queue = match due.map(|at| at.saturating_duration_since(Instant::now())) {
                    // Nothing to do, however long that takes
                    None => self
                        .changed
                        .wait(queue)
                        .unwrap_or_else(PoisonError::into_inner),
                    Some(Duration::ZERO) => {
                        over = true;
                        queue
                    }
                    Some(left) => {
                        let back = self.changed.wait_timeout(queue, left);
                        back.unwrap_or_else(PoisonError::into_inner).0
                    }
                };
            }
            let waiting = std::mem::take(&mut queue.waiting);
            let dropped = std::mem::take(&mut queue.dropped);
            let closing = queue.closing;
            queue.bytes = 0;
            queue.busy = true;
            drop(queue);

            due = lock(&self.writer).write(waiting, dropped, over || closing);

            let mut queue = lock(&self.queue);
            queue.busy = false;
            // Decided while nobody can add anything: what comes later finds
            // that there is no thread
            queue.direct = closing && queue.waiting.is_empty() && queue.dropped == 0;
            let done = queue.direct;
            drop(queue);
            self.changed.notify_all();
            if done {
                return;
            }
        }
    }
}

struct Writer {
    path: PathBuf,
    /// `None` for the standard error output.
    file: Option<File>,
    max: u64,
    dedup: Dedup,
}

struct Status {
    size: u64,
    /// It is the file that has the path now.
    at_path: bool,
    /// It has no name any more.
    deleted: bool,
}

impl Writer {
    /// Writes messages and, with `count`, the number of repetitions that waits.
    /// Returns when that is to be written, if there is one left.
    fn write(
        &mut self,
        messages: Vec<(SystemTime, String)>,
        dropped: u64,
        count: bool,
    ) -> Option<Instant> {
        let mut out = String::new();
        for (at, message) in messages {
            self.dedup.add(&mut out, at, message);
        }
        let now = SystemTime::now();
        if count {
            self.dedup.flush(&mut out, now);
        }
        if dropped > 0 {
            let text = format!("({dropped} messages were left out: the disk did not keep up)");
            self.dedup.line(&mut out, now, &text);
        }
        if !out.is_empty() {
            // In one piece, so that lines of others in the same file stay
            // whole. Nobody can be told when it fails
            let _ = match &mut self.file {
                Some(file) => file.write_all(out.as_bytes()),
                None => io::stderr().lock().write_all(out.as_bytes()),
            };
            if self.status().is_some_and(|s| s.size > self.max) {
                self.rotate();
            }
        }
        self.dedup.due(now).map(|left| Instant::now() + left)
    }

    /// What the output is, `None` when it is not a regular file.
    fn status(&self) -> Option<Status> {
        let out = match &self.file {
            Some(file) => rustix::fs::fstat(file),
            None => rustix::fs::fstat(io::stderr()),
        };
        let out = out
            .ok()
            .filter(|s| FileType::from_raw_mode(s.st_mode).is_file())?;
        let named = rustix::fs::lstat(&self.path).ok();
        Some(Status {
            size: out.st_size as u64,
            at_path: named.is_some_and(|n| (n.st_dev, n.st_ino) == (out.st_dev, out.st_ino)),
            deleted: out.st_nlink == 0,
        })
    }

    fn rotate(&mut self) {
        let Some(status) = self.status() else { return };
        if status.at_path {
            if fs::rename(&self.path, beside(&self.path, ".1")).is_err() {
                return;
            }
        } else if !status.deleted {
            // Started with another file: not ours to move
            return;
        }
        let Ok(new) = open(&self.path) else { return };
        if self.file.is_some() {
            self.file = Some(new);
        } else {
            let _ = rustix::stdio::dup2_stdout(&new);
            let _ = rustix::stdio::dup2_stderr(&new);
        }
    }
}

fn open(path: &Path) -> io::Result<File> {
    options().append(true).create(true).open(path)
}

/// A thread that ended with a panic in the middle of this leaves nothing half
/// done that matters more than going on.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

static GLOBAL: OnceLock<Log> = OnceLock::new();

/// Makes this the log of the process, the one `log!` writes to. Only the first
/// call counts.
pub fn set_global(log: Log) {
    let _ = GLOBAL.set(log);
}

/// Writes to the log of the process, or to the standard error output as long
/// as there is none. Meant to be used through [`crate::log!`].
pub fn write(message: fmt::Arguments<'_>) {
    match GLOBAL.get() {
        Some(log) => log.write(message),
        None => eprintln!("{}", clean(&message.to_string())),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::ops::Deref;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU32, Ordering};

    pub struct Scratch(PathBuf);

    impl Deref for Scratch {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub fn scratch() -> Scratch {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("dcd-logs-{}-{n}", std::process::id()));
        fs::create_dir_all(&p).unwrap();
        Scratch(p)
    }

    fn stamp(_: SystemTime) -> String {
        "T".into()
    }

    const LONG: Duration = Duration::from_secs(20);

    fn text(p: &Path) -> String {
        fs::read_to_string(p).unwrap_or_default()
    }

    #[test]
    fn from_many_threads() {
        let d = scratch();
        let p = d.join("dcd.log");
        let log = Log::new(Output::File(p.clone()), stamp).unwrap();
        assert!(log.is_file());
        thread::scope(|s| {
            for t in 0..8 {
                let log = log.clone();
                s.spawn(move || {
                    for n in 0..500 {
                        log.write(format_args!("{t} {n}"));
                    }
                });
            }
        });
        assert!(log.flush(LONG));
        let all = text(&p);
        assert_eq!(all.lines().count(), 4000);
        // Each thread's lines are in their order
        for t in 0..8 {
            let mine: Vec<_> = all
                .lines()
                .filter_map(|l| l.strip_prefix(&format!("T {t} ")))
                .collect();
            assert!(mine.iter().enumerate().all(|(i, n)| n.parse() == Ok(i)));
        }
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn nothing_is_lost_at_the_end() {
        let d = scratch();
        for (n, dropped) in [(1, true), (2, false)] {
            let p = d.join(format!("{n}.log"));
            let log = Log::new(Output::File(p.clone()), stamp).unwrap();
            for i in 0..2000 {
                log.write(format_args!("{i}"));
            }
            for _ in 0..3 {
                log.write(format_args!("last"));
            }
            if dropped {
                drop(log);
            } else {
                assert!(log.close(LONG));
                // Even after that
                log.write(format_args!("after"));
                log.write(format_args!("after"));
                assert!(log.close(LONG) && log.flush(LONG));
            }
            let all = text(&p);
            let mut lines = all.lines().skip(1999);
            assert_eq!(lines.next(), Some("T 1999"));
            assert_eq!(lines.next(), Some("T last"));
            assert_eq!(
                lines.next(),
                Some("T (the previous message was repeated 2 more times)")
            );
            assert_eq!(lines.next(), (!dropped).then_some("T after"));
            assert_eq!(all.matches("after").count(), if dropped { 0 } else { 1 });
        }
    }

    /// While another thread writes and closes at the same time.
    #[test]
    fn nothing_is_lost_while_it_closes() {
        let d = scratch();
        for round in 0..50 {
            let p = d.join(format!("{round}.log"));
            let log = Log::new(Output::File(p.clone()), stamp).unwrap();
            let other = log.clone();
            let writing =
                thread::spawn(move || (0..200).for_each(|n| other.write(format_args!("{n}"))));
            thread::sleep(Duration::from_micros(round * 20));
            assert!(log.close(LONG));
            writing.join().unwrap();
            let all = text(&p);
            let numbers: Vec<u32> = all.lines().map(|l| l[2..].parse().unwrap()).collect();
            assert_eq!(numbers, (0..200).collect::<Vec<_>>(), "round {round}");
        }
    }

    /// The disk stands still: whoever writes does not wait for it, and what
    /// does not fit is counted.
    #[test]
    fn a_slow_disk() {
        let d = scratch();
        let p = d.join("dcd.log");
        let log = Log::new(Output::File(p.clone()), stamp).unwrap();
        let disk = lock(&log.shared().writer);
        let big = "x".repeat(MAX_MESSAGE * 2);
        // Whoever waited here would wait for ever
        for n in 0..40 {
            log.write(format_args!("{n}{big}"));
        }
        assert!(!log.flush(Duration::from_millis(50)));
        assert!(!log.close(Duration::from_millis(50)));
        drop(disk);
        assert!(log.close(LONG));
        let all = text(&p);
        let kept = all.lines().filter(|l| l.ends_with(" …")).count();
        assert!((15..40).contains(&kept), "{kept}");
        assert!(all.lines().all(|l| l.len() < MAX_MESSAGE + 10));
        let left_out = format!(
            "T ({} messages were left out: the disk did not keep up)",
            40 - kept
        );
        assert!(
            all.lines().any(|l| l == left_out),
            "{:?}",
            all.lines().last()
        );
    }

    #[test]
    fn rotation() {
        let d = scratch();
        let p = d.join("dcd.log");
        let log = Log::with_max(Output::File(p.clone()), stamp, 1000).unwrap();
        for n in 0..100 {
            log.write(format_args!("line {n:020}"));
            assert!(log.flush(LONG));
        }
        let (old, new) = (text(&beside(&p, ".1")), text(&p));
        assert!((1000..1100).contains(&old.len()) && new.len() <= 1000);
        assert!(new.is_empty() || new.starts_with("T line"));
        let last = format!("{old}{new}");
        assert!(last.ends_with(&format!("T line {:020}\n", 99)));
        // On request, also a small one
        log.write(format_args!("before"));
        assert!(log.flush(LONG));
        log.rotate();
        log.write(format_args!("after"));
        assert!(log.flush(LONG));
        assert!(text(&beside(&p, ".1")).ends_with("T before\n"));
        assert_eq!(text(&p), "T after\n");
        // Deleted by somebody: the next rotation starts a new one
        fs::remove_file(&p).unwrap();
        log.rotate();
        log.write(format_args!("new"));
        assert!(log.flush(LONG));
        assert_eq!(text(&p), "T new\n");
        // Another file has the name: it is left alone
        fs::rename(&p, d.join("moved")).unwrap();
        fs::write(&p, "ORIGINAL").unwrap();
        log.rotate();
        log.write(format_args!("moved"));
        assert!(log.flush(LONG) && !log.is_file());
        assert_eq!(text(&p), "ORIGINAL");
        assert_eq!(text(&d.join("moved")), "T new\nT moved\n");
    }

    /// dcd itself as the service script starts it, in a process of its own.
    /// Does nothing unless the next test starts it.
    #[test]
    fn child() {
        let Some(p) = std::env::var_os("DCD_LOGS_CHILD") else {
            return;
        };
        let log = Log::with_max(Output::Stderr(p.into()), stamp, 2000).unwrap();
        set_global(log.clone());
        crate::log!("is a file: {}", log.is_file());
        for n in 0..200 {
            crate::log!("line {n:020}");
            assert!(log.flush(LONG));
        }
        println!("to standard output");
        crate::log!("bye");
        crate::log!("bye");
        // Without a proper end: what the hook does for a panic
        let _ = thread::spawn(|| panic!("crashed")).join();
        assert!(log.close(LONG));
        std::process::exit(0);
    }

    #[test]
    fn standard_output_moves_along() {
        let d = scratch();
        let p = d.join("dcd.log");
        let run = |out: Stdio, err: Stdio| {
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "log::tests::child", "--nocapture"])
                .env("DCD_LOGS_CHILD", &p)
                .stdout(out)
                .stderr(err)
                .output()
                .unwrap()
        };
        let file = File::options().append(true).create(true).open(&p).unwrap();
        assert!(
            run(file.try_clone().unwrap().into(), file.into())
                .status
                .success()
        );
        let (old, new) = (text(&beside(&p, ".1")), text(&p));
        assert!(
            old.len() > 2000 && old.len() < 2100 && new.len() < 2200,
            "{} {}",
            old.len(),
            new.len()
        );
        for want in [
            &format!("T line {:020}\n", 199),
            "to standard output\n",
            "T bye\n",
            "crashed",
            "repeated 1 more times",
        ] {
            assert!(new.contains(want), "{want:?} not in {new}");
        }

        // A terminal or a pipe is never rotated, and a file of that name is
        // left alone
        fs::write(&p, "ORIGINAL").unwrap();
        let out = run(Stdio::null(), Stdio::piped());
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(err.contains("is a file: false") && err.contains(&format!("{:020}", 199)));
        assert_eq!(text(&p), "ORIGINAL");
    }
}
