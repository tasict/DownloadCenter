//! One connection: how long it may take, and how it ends.

use std::io;
use std::pin::Pin;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::time::{Instant, Sleep, sleep};

/// What is taken after the last answer: about as much as was on its way.
const PARTING_BYTES: usize = 1 << 20;

/// How long a connection may take for what.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// From the first byte of a request to the end of its headers.
    pub headers: Duration,
    /// Between two requests.
    pub idle: Duration,
    /// Nothing of an answer can be sent. The NAS's web server gives up long
    /// before, when the browser behind it does not read.
    pub stuck: Duration,
    /// After the last answer, when the rest of a request is still on its way:
    /// a connection that is closed at once takes the answer with it.
    pub parting: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            headers: Duration::from_secs(30),
            idle: Duration::from_secs(120),
            stuck: Duration::from_secs(600),
            parting: Duration::from_millis(500),
        }
    }
}

/// What a connection is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Nothing, since the last answer.
    Idle,
    /// A request comes in.
    Headers,
    /// A request is answered.
    Busy,
}

#[derive(Debug)]
struct Doing {
    phase: Phase,
    since: Instant,
    /// Since when nothing of an answer can be sent.
    stuck: Option<Instant>,
    /// The other side is still sending something nobody will read.
    unread: bool,
}

/// What is known of a connection outside of it.
#[derive(Debug)]
pub(crate) struct Watch {
    doing: Mutex<Doing>,
    /// Somebody else needs its place.
    pub leave: Notify,
}

impl Watch {
    pub fn new() -> Watch {
        Watch {
            doing: Mutex::new(Doing {
                // Whoever connects has something to ask
                phase: Phase::Headers,
                since: Instant::now(),
                stuck: None,
                unread: false,
            }),
            leave: Notify::new(),
        }
    }

    fn doing(&self) -> MutexGuard<'_, Doing> {
        self.doing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn turn(&self, phase: Phase) {
        let mut doing = self.doing();
        doing.phase = phase;
        doing.since = Instant::now();
    }

    pub fn request(&self) {
        self.turn(Phase::Busy);
    }

    pub fn answered(&self) {
        self.turn(Phase::Idle);
    }

    pub fn unread(&self) {
        self.doing().unread = true;
    }

    /// Since when it has no request in hand.
    pub fn free_since(&self) -> Option<Instant> {
        let doing = self.doing();
        (doing.phase != Phase::Busy).then_some(doing.since)
    }

    /// How long it may still go on as it does. Zero: too long already.
    pub fn left(&self, limits: &Limits) -> Duration {
        let doing = self.doing();
        let (since, limit) = match (doing.phase, doing.stuck) {
            (_, Some(since)) => (since, limits.stuck),
            (Phase::Idle, None) => (doing.since, limits.idle),
            (Phase::Headers, None) => (doing.since, limits.headers),
            // The body has limits of its own, and an answer takes what it takes
            (Phase::Busy, None) => return limits.headers,
        };
        // Looked at again soon enough for a request that comes meanwhile
        limit.saturating_sub(since.elapsed()).min(limits.headers)
    }
}

/// Tells the [`Watch`] what goes through.
pub(crate) struct Stream<'w> {
    tcp: TcpStream,
    watch: &'w Watch,
    parting: Duration,
    /// Runs once the last answer is sent.
    deadline: Option<Pin<Box<Sleep>>>,
    /// Bytes after it.
    taken: usize,
}

impl Stream<'_> {
    pub fn new<'w>(tcp: TcpStream, watch: &'w Watch, limits: &Limits) -> Stream<'w> {
        Stream {
            tcp,
            watch,
            parting: limits.parting,
            deadline: None,
            taken: 0,
        }
    }

    fn sent<T>(&self, result: Poll<T>) -> Poll<T> {
        let mut doing = self.watch.doing();
        match result {
            Poll::Pending => _ = doing.stuck.get_or_insert_with(Instant::now),
            Poll::Ready(_) => doing.stuck = None,
        }
        result
    }
}

impl AsyncRead for Stream<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buffer.filled().len();
        ready!(Pin::new(&mut self.tcp).poll_read(context, buffer))?;
        if buffer.filled().len() > before {
            let mut doing = self.watch.doing();
            if doing.phase == Phase::Idle {
                doing.phase = Phase::Headers;
                doing.since = Instant::now();
            }
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Stream<'_> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.tcp).poll_write(context, data);
        self.sent(written)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        data: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.tcp).poll_write_vectored(context, data);
        self.sent(written)
    }

    fn is_write_vectored(&self) -> bool {
        self.tcp.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tcp).poll_flush(context)
    }

    /// Says that no more will come, then gives the other side time to read the
    /// answer.
    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(Pin::new(&mut self.tcp).poll_shutdown(context))?;
        if !self.watch.doing().unread {
            return Poll::Ready(Ok(()));
        }
        let stream = &mut *self;
        let parting = stream.parting;
        let deadline = stream
            .deadline
            .get_or_insert_with(|| Box::pin(sleep(parting)));
        if deadline.as_mut().poll(context).is_ready() {
            return Poll::Ready(Ok(()));
        }
        let mut scratch = [0; 16 << 10];
        while stream.taken < PARTING_BYTES {
            let mut buffer = ReadBuf::new(&mut scratch);
            match ready!(Pin::new(&mut stream.tcp).poll_read(context, &mut buffer)) {
                Ok(()) if !buffer.filled().is_empty() => stream.taken += buffer.filled().len(),
                _ => return Poll::Ready(Ok(())),
            }
        }
        // Whoever goes on sending has to wait, and so does this
        Poll::Pending
    }
}
