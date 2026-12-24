use std::fmt;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use dcd_net::{Caller, ErrorKind, Net, Purpose, Request, Response};
use tokio::task::{JoinSet, spawn_blocking};
use tokio::time::sleep;

use crate::files::beginning;

/// Largest package.
const MOST: u64 = 512 << 20;
const REDIRECTS: u32 = 10;
const SMALL_FILE: Duration = Duration::from_secs(60);
const PART: Duration = Duration::from_secs(10 * 60);
const WHOLE: Duration = Duration::from_secs(30 * 60);
/// Bytes that are written at once.
const PIECE: usize = 256 << 10;

/// Packages come in parts over several connections when the server takes
/// ranges: a slow route to a content network limits each connection, not the
/// line.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Parts {
    pub(crate) size: u64,
    pub(crate) workers: u64,
    pub(crate) tries: u32,
    /// Before the second try; twice that before the third.
    pub(crate) pause: Duration,
}

impl Default for Parts {
    fn default() -> Parts {
        Parts {
            size: 1 << 20,
            workers: 6,
            tries: 3,
            pause: Duration::from_secs(1),
        }
    }
}

/// Why something was not fetched. It names the server, not the address, which
/// can have a signature in it.
#[derive(Debug)]
pub(crate) enum Failure {
    Net(dcd_net::Error),
    Status(String, u16),
    File(io::Error),
    /// The address is of a kind that is not taken.
    Refused,
    /// What is too large.
    TooLarge(&'static str),
    /// The server sent another part than the one asked for.
    Range(String),
    Size(u64, u64),
    /// Bytes that came, and those that were announced.
    Short(u64, u64),
    /// The server answered a range with the whole file.
    NoRanges,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Net(error) => error.fmt(f),
            Failure::Status(host, status) => write!(f, "{host}: HTTP {status}"),
            Failure::File(error) => error.fmt(f),
            Failure::Refused => f.write_str("the address is not an https one"),
            Failure::TooLarge(what) => write!(f, "the {what} is too large"),
            Failure::Range(range) => write!(f, "unexpected Content-Range {range:?}"),
            Failure::Size(now, before) => {
                write!(f, "the package changed size ({now}, was {before})")
            }
            Failure::Short(got, all) => write!(f, "downloaded {got} of {all} bytes"),
            Failure::NoRanges => f.write_str("the server stopped taking ranges"),
        }
    }
}

impl From<dcd_net::Error> for Failure {
    fn from(error: dcd_net::Error) -> Failure {
        Failure::Net(error)
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Failure {
        Failure::File(error)
    }
}

/// How much of the package has arrived.
#[derive(Debug, Default)]
pub(crate) struct Progress {
    pub(crate) done: AtomicU64,
    pub(crate) total: AtomicU64,
}

/// Gets the files of a release.
#[derive(Clone)]
pub(crate) struct Fetcher {
    pub(crate) net: Net,
    pub(crate) agent: String,
    /// Whether the feed is not the project's: then plain http and files of this
    /// NAS are taken too. The signature counts there as well.
    pub(crate) custom: bool,
    pub(crate) parts: Parts,
}

impl Fetcher {
    /// A small file as a whole.
    pub(crate) async fn small(&self, url: &str, most: u64) -> Result<Vec<u8>, Failure> {
        if let Some(path) = self.path(url) {
            let path = path.to_owned();
            let content = blocking(move || beginning(Path::new(&path), most + 1)).await?;
            let fits = content.len() as u64 <= most;
            return fits.then_some(content).ok_or(Failure::TooLarge("file"));
        }
        let request = self.request(url)?.timeout(SMALL_FILE).limit(most);
        let (answer, _) = self.send(request, None).await?;
        Ok(answer.bytes().await?)
    }

    /// Downloads a package into a new file.
    pub(crate) async fn package(
        &self,
        url: &str,
        to: &Path,
        progress: &Arc<Progress>,
    ) -> Result<(), Failure> {
        let _ = std::fs::remove_file(to);
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(to)?;
        if let Some(path) = self.path(url) {
            let from = File::open(path)?;
            let mut to = file;
            let copied = blocking(move || {
                let copied = io::copy(&mut io::Read::take(from, MOST + 1), &mut to)?;
                to.sync_all().map(|()| copied)
            });
            let copied = copied.await?;
            progress.total.store(copied, Ordering::Relaxed);
            progress.done.store(copied, Ordering::Relaxed);
            return (copied <= MOST)
                .then_some(())
                .ok_or(Failure::TooLarge("package"));
        }
        let file = Arc::new(file);
        match self.in_parts(url, &file, progress).await {
            Err(Failure::NoRanges) => {
                file.set_len(0)?;
                let request = self.request(url)?.timeout(WHOLE).limit(MOST);
                let (answer, _) = self.send(request, None).await?;
                save_whole(answer, &file, progress).await?;
            }
            done => done?,
        }
        blocking(move || file.sync_all()).await?;
        Ok(())
    }

    fn path<'a>(&self, url: &'a str) -> Option<&'a str> {
        url.strip_prefix("file://").filter(|_| self.custom)
    }

    fn request(&self, url: &str) -> Result<Request, Failure> {
        let http = self.custom && url.starts_with("http://");
        if !http && !url.starts_with("https://") {
            return Err(Failure::Refused);
        }
        let request = Request::get(url, Caller::System, Purpose::Project)?;
        Ok(request.header("User-Agent", &self.agent)?)
    }

    /// Sends a request and follows redirects. Gives back the answer, when it is
    /// a good one, and the address that gave it.
    async fn send(
        &self,
        mut request: Request,
        range: Option<(u64, u64)>,
    ) -> Result<(Response, String), Failure> {
        loop {
            if let Some((from, to)) = range {
                // A redirect to another server leaves it out
                request = request.header("Range", format!("bytes={from}-{to}"))?;
            }
            let answer = self.net.send(&request).await?;
            if let Some(next) = request.redirect(&answer, REDIRECTS) {
                request = next?;
                continue;
            }
            let status = answer.status.as_u16();
            let good = match range {
                Some(_) => status == 200 || status == 206,
                None => answer.status.is_success(),
            };
            if !good {
                let host = request.url().hostname().into_owned();
                return Err(Failure::Status(host, status));
            }
            let url = String::from_utf8_lossy(&request.url().to_bytes()).into_owned();
            return Ok((answer, url));
        }
    }

    /// Asks for the first part. A server that takes ranges gets the others from
    /// several workers, one at a time each, so a slow connection does not hold
    /// up the end; one that answers with the whole file is read in one piece.
    /// The parts go straight to where the first one was redirected, and to the
    /// original address again once that fails: a signature in it may have run
    /// out.
    async fn in_parts(
        &self,
        url: &str,
        file: &Arc<File>,
        progress: &Arc<Progress>,
    ) -> Result<(), Failure> {
        let size = self.parts.size;
        let request = self.request(url)?.timeout(WHOLE).limit(MOST);
        let (mut answer, found) = self.send(request, Some((0, size - 1))).await?;
        if answer.status.as_u16() == 200 {
            return save_whole(answer, file, progress).await;
        }
        let (first, total) = range_of(&answer, 0, size - 1)?;
        if total > MOST {
            return Err(Failure::TooLarge("package"));
        }
        progress.total.store(total, Ordering::Relaxed);
        progress.done.store(0, Ordering::Relaxed);
        let saved = save(&mut answer, file, 0, &[&progress.done]).await?;
        if saved != first {
            return Err(Failure::Short(saved, first));
        }
        let all = Arc::new(Package {
            fetcher: self.clone(),
            url: url.to_owned(),
            source: Mutex::new(found),
            file: file.clone(),
            total,
            next: AtomicU64::new(first),
            progress: progress.clone(),
        });
        let mut workers = JoinSet::new();
        for _ in 0..self.parts.workers.min((total - first).div_ceil(size)) {
            workers.spawn(all.clone().work());
        }
        // The first failure ends the others
        while let Some(done) = workers.join_next().await {
            done.map_err(io::Error::other)??;
        }
        Ok(())
    }
}

/// A package that is downloaded in parts.
struct Package {
    fetcher: Fetcher,
    url: String,
    /// Where the parts are asked for now.
    source: Mutex<String>,
    file: Arc<File>,
    total: u64,
    next: AtomicU64,
    progress: Arc<Progress>,
}

impl Package {
    async fn work(self: Arc<Self>) -> Result<(), Failure> {
        let size = self.fetcher.parts.size;
        loop {
            let from = self.next.fetch_add(size, Ordering::Relaxed);
            if from >= self.total {
                return Ok(());
            }
            self.part(from, (from + size).min(self.total) - 1).await?;
        }
    }

    /// Downloads the bytes `from` to `to`, trying again a few times.
    async fn part(&self, from: u64, to: u64) -> Result<(), Failure> {
        let mut tried = 0;
        loop {
            let done = AtomicU64::new(0);
            let error = match self.try_part(from, to, &done).await {
                Ok(()) => return Ok(()),
                Err(Failure::NoRanges) => return Err(Failure::NoRanges),
                Err(error) => error,
            };
            let lost = done.load(Ordering::Relaxed);
            self.progress.done.fetch_sub(lost, Ordering::Relaxed);
            tried += 1;
            // The disk does not get better by asking again
            if tried >= self.fetcher.parts.tries || matches!(error, Failure::File(_)) {
                return Err(error);
            }
            self.url.clone_into(&mut self.source());
            sleep(self.fetcher.parts.pause * tried).await;
        }
    }

    async fn try_part(&self, from: u64, to: u64, done: &AtomicU64) -> Result<(), Failure> {
        let source = self.source().clone();
        let length = to - from + 1;
        let request = self.fetcher.request(&source)?.timeout(PART).limit(length);
        let (mut answer, _) = self.fetcher.send(request, Some((from, to))).await?;
        if answer.status.as_u16() == 200 {
            return Err(Failure::NoRanges);
        }
        let (_, total) = range_of(&answer, from, to)?;
        if total != self.total {
            return Err(Failure::Size(total, self.total));
        }
        let counts = [done, &self.progress.done];
        let saved = save(&mut answer, &self.file, from, &counts).await?;
        if saved != length {
            return Err(Failure::Short(saved, length));
        }
        Ok(())
    }

    fn source(&self) -> std::sync::MutexGuard<'_, String> {
        self.source.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The answer that has the package from its first byte to its last.
async fn save_whole(
    mut answer: Response,
    file: &Arc<File>,
    progress: &Progress,
) -> Result<(), Failure> {
    progress.done.store(0, Ordering::Relaxed);
    if let Some(length) = answer.length.filter(|length| *length > 0) {
        progress.total.store(length, Ordering::Relaxed);
    }
    let saved = save(&mut answer, file, 0, &[&progress.done]).await;
    saved.map(drop).map_err(|error| match error {
        Failure::Net(error) if *error.kind() == ErrorKind::TooLarge => Failure::TooLarge("package"),
        error => error,
    })
}

/// Writes a body to `file` from `at` on, and adds what is written to `counts`.
async fn save(
    answer: &mut Response,
    file: &Arc<File>,
    at: u64,
    counts: &[&AtomicU64],
) -> Result<u64, Failure> {
    let mut saved = 0;
    let mut open = true;
    while open {
        let mut piece = Vec::with_capacity(PIECE);
        while open && piece.len() < PIECE {
            match answer.chunk().await? {
                Some(bytes) => piece.extend_from_slice(&bytes),
                None => open = false,
            }
        }
        let (length, file) = (piece.len() as u64, file.clone());
        blocking(move || file.write_all_at(&piece, at + saved)).await?;
        saved += length;
        for count in counts {
            count.fetch_add(length, Ordering::Relaxed);
        }
    }
    Ok(saved)
}

/// The length of the part in an answer that was asked for the bytes `from` to
/// `to`, and the size of the whole file, which can end earlier.
fn range_of(answer: &Response, from: u64, to: u64) -> Result<(u64, u64), Failure> {
    let header = answer.headers.get("Content-Range");
    let text = header.map_or(&b""[..], |value| value.as_bytes());
    let text = String::from_utf8_lossy(text);
    let read = || {
        let (range, total) = text.strip_prefix("bytes ")?.split_once('/')?;
        let (first, last) = range.split_once('-')?;
        let number = |text: &str| {
            let digits = text.bytes().all(|c| c.is_ascii_digit());
            text.parse::<u64>().ok().filter(|_| digits)
        };
        let (first, last, total) = (number(first)?, number(last)?, number(total)?);
        let ends = last == to || last == total.checked_sub(1)?;
        let fits = first == from && first <= last && last <= to && last < total;
        (ends && fits).then(|| (last - first + 1, total))
    };
    read().ok_or_else(|| Failure::Range(text.chars().take(100).collect()))
}

/// Runs what waits for the disk where it holds nothing up.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T, Failure> {
    let done = spawn_blocking(work).await;
    done.map_err(io::Error::other)?.map_err(Failure::File)
}
