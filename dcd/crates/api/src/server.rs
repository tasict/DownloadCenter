//! Taking connections.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::header::{CONNECTION, HeaderValue};
use http::{Request, Response};
use hyper::body::{Body as HttpBody, Frame, Incoming, SizeHint};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use crate::answer::{Body, Error};
use crate::app::Api;
use crate::connection::{Limits, Stream, Watch};

/// Connections at a time. When there is one more, the one that has done nothing
/// for longest is closed; while all are at work, the next one waits.
const MOST: usize = 512;
/// Headers of a request, and bytes in all of them. The web server in front
/// passes on a hundred of its own.
const MOST_HEADERS: usize = 200;
const MOST_HEADER_BYTES: usize = 128 << 10;

/// Listens on the NAS itself only: whoever comes from outside comes through
/// the NAS's web server.
pub fn listen(port: u16) -> io::Result<TcpListener> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// Answers requests until `stop` ends, then takes no new ones and gives those
/// that are under way so long to end.
pub async fn run(
    listener: TcpListener,
    api: Arc<Api>,
    stop: impl Future<Output = ()>,
    patience: Duration,
) -> io::Result<()> {
    run_with(listener, api, stop, patience, Limits::default()).await
}

pub(crate) async fn run_with(
    listener: TcpListener,
    api: Arc<Api>,
    stop: impl Future<Output = ()>,
    patience: Duration,
    limits: Limits,
) -> io::Result<()> {
    let listener = tokio::net::TcpListener::from_std(listener)?;
    let (stopping, stopped) = watch::channel(false);
    let mut connections = Connections::default();
    let mut stop = pin!(stop);
    loop {
        connections.make_room();
        tokio::select! {
            () = &mut stop => break,
            Some(_) = connections.tasks.join_next(), if !connections.tasks.is_empty() => {}
            // One of them may have finished its request
            () = sleep(Duration::from_secs(1)), if connections.tasks.len() >= MOST => {}
            accepted = listener.accept(), if connections.tasks.len() < MOST => match accepted {
                Ok((tcp, peer)) => {
                    let watch = connections.watch();
                    let connection = serve(tcp, peer, api.clone(), watch, stopped.clone(), limits);
                    connections.tasks.spawn(connection);
                }
                Err(error) => {
                    dcd_logs::log!("api: cannot take a connection: {error}");
                    sleep(Duration::from_millis(500)).await;
                }
            },
        }
    }
    drop(listener);
    // Nobody listens when there are no connections
    let _ = stopping.send(true);
    let all = async { while connections.tasks.join_next().await.is_some() {} };
    let _ = timeout(patience, all).await;
    Ok(())
}

#[derive(Default)]
struct Connections {
    tasks: JoinSet<()>,
    /// Some of these may be over.
    watches: Vec<std::sync::Weak<Watch>>,
}

impl Connections {
    fn watch(&mut self) -> Arc<Watch> {
        let watch = Arc::new(Watch::new());
        if self.watches.len() >= 2 * self.tasks.len().max(8) {
            self.watches.retain(|watch| watch.strong_count() > 0);
        }
        self.watches.push(Arc::downgrade(&watch));
        watch
    }

    fn make_room(&self) {
        if self.tasks.len() < MOST {
            return;
        }
        let watches = self.watches.iter().filter_map(std::sync::Weak::upgrade);
        let free = watches.filter_map(|watch| Some((watch.free_since()?, watch)));
        if let Some((_, watch)) = free.min_by_key(|(since, _)| *since) {
            watch.leave.notify_one();
        }
    }
}

async fn serve(
    tcp: TcpStream,
    peer: SocketAddr,
    api: Arc<Api>,
    watch: Arc<Watch>,
    mut stopped: watch::Receiver<bool>,
    limits: Limits,
) {
    // Answers are written in one go, and nothing is gained by waiting
    let _ = tcp.set_nodelay(true);
    let service = service_fn(|request| answer(request, peer, api.clone(), watch.clone()));
    let stream = TokioIo::new(Stream::new(tcp, &watch, &limits));
    let mut connection = pin!(
        http1::Builder::new()
            .timer(TokioTimer::new())
            // The watch does this, and tells a request from the time between
            .header_read_timeout(None)
            .max_headers(MOST_HEADERS)
            .max_buf_size(MOST_HEADER_BYTES)
            .title_case_headers(true)
            .serve_connection(stream, service)
    );
    let mut stopping = false;
    loop {
        let left = watch.left(&limits);
        if left.is_zero() {
            return;
        }
        tokio::select! {
            // It ends when the other side is gone or sent nonsense: nobody is
            // interested in that
            _ = connection.as_mut() => return,
            () = watch.leave.notified() => {
                // Not when a request came in the meantime
                if watch.free_since().is_some() {
                    return;
                }
            }
            _ = stopped.wait_for(|stopped| *stopped), if !stopping => {
                stopping = true;
                connection.as_mut().graceful_shutdown();
            }
            () = sleep(left) => {}
        }
    }
}

/// Answers in a task of its own: what was begun is finished, also when nobody
/// waits for it any more, and a panic is the end of this request only.
async fn answer(
    request: Request<Incoming>,
    peer: SocketAddr,
    api: Arc<Api>,
    watch: Arc<Watch>,
) -> Result<Response<Watched>, io::Error> {
    watch.request();
    let (answer, goes_on) = tokio::spawn(api.respond(request, peer))
        .await
        .unwrap_or_else(|_| {
            dcd_logs::log!("api: a request ended in a panic");
            (Error::internal().answer(Default::default()), false)
        });
    let mut response = Response::<Body>::from(answer);
    if !goes_on {
        watch.unread();
        let close = HeaderValue::from_static("close");
        response.headers_mut().insert(CONNECTION, close);
    }
    Ok(response.map(|body| Watched { body, watch }))
}

/// The body of an answer. The connection is free once it is sent.
struct Watched {
    body: Body,
    watch: Arc<Watch>,
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.watch.answered();
    }
}

impl HttpBody for Watched {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        Pin::new(&mut self.body).poll_frame(context)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}
