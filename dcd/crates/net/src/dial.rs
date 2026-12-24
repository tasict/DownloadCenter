use std::future::Future;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until, timeout};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::address::interleave;
use crate::error::{ErrorKind, connect_error, tls_error};

/// For one connection attempt, one handshake, and all that is said to a proxy.
pub(crate) const STEP: Duration = Duration::from_secs(15);

/// How long an address is alone before the next one is tried as well: while the
/// connection is not made, and while a made one has not finished its TLS
/// handshake. Some broken paths let small packets through and drop the server's
/// long answer.
pub(crate) const CONNECT_STAGGER: Duration = Duration::from_millis(250);
pub(crate) const HANDSHAKE_STAGGER: Duration = Duration::from_secs(2);

/// Tells the race that an attempt has got as far as a connection.
pub(crate) struct Connected(usize, UnboundedSender<usize>);

impl Connected {
    fn now(self) {
        let _ = self.1.send(self.0);
    }
}

/// Tries the addresses one after the other without waiting for one that hangs
/// (RFC 8305), and returns the first that worked. The others are dropped, and
/// so is everything when the caller stops waiting.
async fn race<T, F>(
    addresses: &[IpAddr],
    attempt: impl Fn(IpAddr, Connected) -> F,
) -> Result<T, ErrorKind>
where
    T: Send + 'static,
    F: Future<Output = Result<T, ErrorKind>> + Send + 'static,
{
    let mut left = interleave(addresses).into_iter().enumerate();
    let mut attempts = JoinSet::new();
    let (made, mut connected) = unbounded_channel();
    let mut last = ErrorKind::NoAddress;
    let mut newest = 0;
    let mut next_at = Instant::now();
    while left.len() > 0 || !attempts.is_empty() {
        tokio::select! {
            Some(done) = attempts.join_next() => match done {
                Ok(Ok(it)) => return Ok(it),
                Ok(Err(e)) => (last, next_at) = (e, Instant::now()),
                Err(_) => next_at = Instant::now(),
            },
            Some(which) = connected.recv() => {
                if which == newest {
                    next_at = Instant::now() + HANDSHAKE_STAGGER;
                }
            }
            () = sleep_until(next_at), if left.len() > 0 => {
                if let Some((which, ip)) = left.next() {
                    attempts.spawn(attempt(ip, Connected(which, made.clone())));
                    (newest, next_at) = (which, Instant::now() + CONNECT_STAGGER);
                }
            }
        }
    }
    Err(last)
}

async fn connect(ip: IpAddr, port: u16) -> Result<TcpStream, ErrorKind> {
    match timeout(STEP, TcpStream::connect((ip, port))).await {
        Ok(Ok(stream)) => {
            // Only costs speed when it fails
            let _ = stream.set_nodelay(true);
            Ok(stream)
        }
        Ok(Err(e)) => Err(connect_error(&e)),
        Err(_) => Err(ErrorKind::TimedOut),
    }
}

/// Connects to the first of these addresses that answers.
pub(crate) async fn dial(addresses: &[IpAddr], port: u16) -> Result<TcpStream, ErrorKind> {
    race(addresses, |ip, _| connect(ip, port)).await
}

/// Connects to the first of these addresses that finishes a TLS handshake: one
/// that takes the connection and never answers does not hold up the others.
pub(crate) async fn dial_tls(
    addresses: &[IpAddr],
    port: u16,
    config: &Arc<ClientConfig>,
    name: &ServerName<'static>,
) -> Result<TlsStream<TcpStream>, ErrorKind> {
    race(addresses, |ip, connected| {
        let (config, name) = (config.clone(), name.clone());
        async move {
            let stream = connect(ip, port).await?;
            connected.now();
            handshake(stream, &config, &name).await
        }
    })
    .await
}

pub(crate) async fn handshake(
    stream: TcpStream,
    config: &Arc<ClientConfig>,
    name: &ServerName<'static>,
) -> Result<TlsStream<TcpStream>, ErrorKind> {
    let handshake = TlsConnector::from(config.clone()).connect(name.clone(), stream);
    match timeout(STEP, handshake).await {
        Ok(done) => done.map_err(|e| tls_error(&e)),
        Err(_) => Err(ErrorKind::TimedOut),
    }
}
