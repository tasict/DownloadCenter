//! The only way out of the sandbox: a proxy that dcd is on the inside of. Where
//! a plugin may connect to is decided by `net`, which also makes the connection.

use std::convert::Infallible;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use dcd_net::{Caller, Net, Purpose};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{ReadHalf, WriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::select;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::head::{Ask, HEAD_END, MAX_HEAD};

/// Where PHP connects to; `php.rs` has the address.
pub(crate) const PORT: u16 = 3128;

/// The connections of one run, and the bytes in both directions together.
const MAX_CONNECTIONS: u32 = 30;
const MAX_BYTES: u64 = 16 << 20;
/// How long a connection may be silent.
const IDLE: Duration = Duration::from_secs(20);
const CONNECT: Duration = Duration::from_secs(15);

/// A name nobody can have. The relay answers for it itself, during the
/// self-check only.
const PROBE: &str = "probe.invalid";
pub(crate) const PROBE_ANSWER: &str = "dcd-probe-ok";

/// The relay of one run. Everything it carries ends when it is dropped.
pub(crate) struct Relay {
    net: Net,
    checking: bool,
    traffic: Traffic,
}

#[derive(Default)]
struct Traffic {
    connections: AtomicU32,
    refused: AtomicU32,
    bytes: AtomicU64,
    asked: AtomicBool,
    tunnelled: AtomicBool,
}

/// What went through it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub connections: u32,
    pub refused: u32,
    pub bytes: u64,
    /// The two requests of the self-check.
    pub asked: bool,
    pub tunnelled: bool,
}

impl Relay {
    pub fn new(net: Net, checking: bool) -> Arc<Relay> {
        Arc::new(Relay {
            net,
            checking,
            traffic: Traffic::default(),
        })
    }

    pub fn counts(&self) -> Counts {
        let traffic = &self.traffic;
        Counts {
            connections: traffic.connections.load(Ordering::Relaxed),
            refused: traffic.refused.load(Ordering::Relaxed),
            bytes: traffic.bytes.load(Ordering::Relaxed),
            asked: traffic.asked.load(Ordering::Relaxed),
            tunnelled: traffic.tunnelled.load(Ordering::Relaxed),
        }
    }

    /// Takes the connections PHP opens, until the future is dropped.
    pub async fn serve(self: Arc<Relay>, door: TcpListener) -> Infallible {
        let mut open = JoinSet::new();
        loop {
            select! {
                taken = door.accept() => match taken {
                    Ok((inside, _)) if self.admit() => {
                        let relay = self.clone();
                        open.spawn(async move { relay.carry(inside).await });
                    }
                    Ok(_) => {}
                    // Too many files are open in dcd: that passes
                    Err(_) => sleep(Duration::from_millis(100)).await,
                },
                Some(_) = open.join_next() => {}
            }
        }
    }

    fn admit(&self) -> bool {
        let before = self.traffic.connections.fetch_add(1, Ordering::Relaxed);
        let fits = before < MAX_CONNECTIONS && self.count(0).is_ok();
        if !fits {
            self.refuse();
        }
        fits
    }

    fn refuse(&self) {
        self.traffic.refused.fetch_add(1, Ordering::Relaxed);
    }

    /// Fails from the moment on that the run has moved too much.
    fn count(&self, bytes: usize) -> io::Result<()> {
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        let before = self.traffic.bytes.fetch_add(bytes, Ordering::Relaxed);
        if before.saturating_add(bytes) > MAX_BYTES {
            return Err(io::ErrorKind::QuotaExceeded.into());
        }
        Ok(())
    }

    /// One connection, with one request.
    async fn carry(&self, mut inside: TcpStream) {
        // Whatever goes wrong, PHP sees a connection that ends
        let _ = self.answer(&mut inside).await;
        let _ = inside.shutdown().await;
    }

    async fn answer(&self, inside: &mut TcpStream) -> io::Result<()> {
        let (head, rest) = self.head(inside).await?;
        let Some(ask) = Ask::read(&head) else {
            return self.deny(inside, "400 Bad Request").await;
        };
        if self.checking && ask.host() == PROBE {
            return self.confirm(inside, &ask).await;
        }
        let plugin = Purpose::Plugin;
        let connect = self.net.connect(Caller::System, &plugin, ask.url());
        let Ok(Ok(mut outside)) = timeout(CONNECT, connect).await else {
            return self.deny(inside, "403 Forbidden").await;
        };
        match &ask {
            Ask::Tunnel { .. } => inside.write_all(ESTABLISHED).await?,
            Ask::Plain { head, .. } => outside.write_all(head).await?,
        }
        outside.write_all(&rest).await?;
        self.pass(inside, &mut outside).await;
        Ok(())
    }

    /// Reads a request up to its body, and what came of that already.
    async fn head(&self, inside: &mut TcpStream) -> io::Result<(Vec<u8>, Vec<u8>)> {
        let mut head = Vec::new();
        loop {
            let before = head.len();
            let got = timeout(IDLE, inside.read_buf(&mut head)).await??;
            self.count(got)?;
            // It may have been cut within the end
            let from = before.saturating_sub(HEAD_END.len());
            let end = head[from..]
                .windows(HEAD_END.len())
                .position(|bytes| bytes == HEAD_END);
            if let Some(at) = end {
                let rest = head.split_off(from + at + HEAD_END.len());
                return Ok((head, rest));
            }
            if got == 0 || head.len() > MAX_HEAD {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
    }

    async fn deny(&self, inside: &mut TcpStream, status: &str) -> io::Result<()> {
        self.refuse();
        let answer = format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
        inside.write_all(answer.as_bytes()).await
    }

    async fn confirm(&self, inside: &mut TcpStream, ask: &Ask) -> io::Result<()> {
        if matches!(ask, Ask::Tunnel { .. }) {
            self.traffic.tunnelled.store(true, Ordering::Relaxed);
            return inside.write_all(ESTABLISHED).await;
        }
        self.traffic.asked.store(true, Ordering::Relaxed);
        let answer = format!(
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{PROBE_ANSWER}",
            PROBE_ANSWER.len()
        );
        inside.write_all(answer.as_bytes()).await
    }

    /// Carries bytes both ways until the target has said everything, or neither
    /// side says anything.
    async fn pass(&self, inside: &mut TcpStream, outside: &mut TcpStream) {
        let last = Last::now();
        let (from_inside, to_inside) = inside.split();
        let (from_outside, to_outside) = outside.split();
        let up = self.copy(from_inside, to_outside, &last);
        let down = self.copy(from_outside, to_inside, &last);
        select! {
            _ = down => {}
            // PHP having sent everything is no reason to stop
            Err(_) = up => {}
            () = last.silent() => {}
        }
    }

    async fn copy(
        &self,
        mut from: ReadHalf<'_>,
        mut to: WriteHalf<'_>,
        last: &Last,
    ) -> io::Result<()> {
        let mut buffer = vec![0; 16 << 10];
        loop {
            let got = from.read(&mut buffer).await?;
            last.set();
            if got == 0 {
                return to.shutdown().await;
            }
            self.count(got)?;
            to.write_all(&buffer[..got]).await?;
            last.set();
        }
    }
}

const ESTABLISHED: &[u8] = b"HTTP/1.1 200 Connection Established\r\n\r\n";

/// When a connection last carried something, in either direction: a long answer
/// needs no word from PHP.
struct Last(Mutex<Instant>);

impl Last {
    fn now() -> Last {
        Last(Mutex::new(Instant::now()))
    }

    fn set(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    async fn silent(&self) {
        loop {
            let until = *self.0.lock().unwrap_or_else(PoisonError::into_inner) + IDLE;
            if until <= Instant::now() {
                return;
            }
            sleep_until(until).await;
        }
    }
}
