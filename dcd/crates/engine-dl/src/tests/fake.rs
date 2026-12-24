//! A stand-in for dc-dl on the other end of a link, in this process. For what
//! the real one does not do when it is told to, and where only its requests
//! matter.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::future::Future;
use std::io::{ErrorKind, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::sync::{Arc, Mutex};

use dcd_sidecar::{Health, Life, Up};
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendFlags, recvmsg, send};
use serde_json::{Value, json};
use tokio::io::Interest;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};

use crate::session::Session;
use crate::sidecar::DcDl;

/// What it does for a request, one after the other.
pub enum Frame {
    /// These fields of the head; the others say that nothing is known.
    Head(Value),
    /// Written as soon as there is a file.
    Data(Vec<u8>),
    /// The result. That of a good end comes once there was a file.
    End(Value),
    /// Any message.
    Raw(Value),
    /// Nothing, whatever it is asked, until the door is open.
    Door(Arc<Door>),
}

/// A disk that stands still while it is shut.
pub struct Door {
    is_open: watch::Sender<bool>,
    waiting: watch::Sender<usize>,
}

impl Door {
    pub fn shut() -> Arc<Door> {
        Arc::new(Door {
            is_open: watch::Sender::new(false),
            waiting: watch::Sender::new(0),
        })
    }

    pub fn open(&self) {
        self.is_open.send_replace(true);
    }

    /// Returns when somebody waits.
    pub async fn is_reached(&self) {
        let mut waiting = self.waiting.subscribe();
        waiting.wait_for(|n| *n > 0).await.unwrap();
    }

    /// The same for a thread that may wait.
    pub fn hold(&self) {
        tokio::runtime::Handle::current().block_on(self.pass());
    }

    async fn pass(&self) {
        self.waiting.send_modify(|n| *n += 1);
        let mut is_open = self.is_open.subscribe();
        is_open.wait_for(|open| *open).await.unwrap();
        self.waiting.send_modify(|n| *n -= 1);
    }
}

pub struct Fake {
    health: watch::Receiver<Health<DcDl>>,
    requests: Arc<Mutex<Vec<Value>>>,
    /// Says that the process is gone.
    pub over: watch::Sender<bool>,
}

impl Fake {
    /// `answer` is given each request with its number, from 0.
    pub fn start(answer: impl Fn(usize, &Value) -> Vec<Frame> + Send + Sync + 'static) -> Fake {
        Fake::acting(move |number, request| std::future::ready(answer(number, &request)))
    }

    /// The same for one that does something first.
    pub fn acting<F>(answer: impl Fn(usize, Value) -> F + Send + Sync + 'static) -> Fake
    where
        F: Future<Output = Vec<Frame>> + Send + 'static,
    {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let (tell, health) = watch::channel(Health::Starting);
        let requests = Arc::new(Mutex::new(Vec::new()));
        tokio::spawn(play(theirs, requests.clone(), Arc::new(answer)));
        let (over, process) = Life::new();
        tokio::spawn(async move {
            let nothing = File::open("/dev/null").unwrap();
            let (session, about) = Session::greet(ours, nothing, 1 << 20).await.unwrap();
            tell.send_replace(Health::Up(Up {
                session: Arc::new(session),
                about: Arc::new(about),
                process,
            }));
            // As long as somebody looks
            tell.closed().await;
        });
        Fake {
            health,
            requests,
            over,
        }
    }

    pub fn health(&self) -> watch::Receiver<Health<DcDl>> {
        self.health.clone()
    }

    pub fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }
}

/// What dc-dl says of itself.
pub fn about() -> Value {
    json!({"protocol": 2, "version": "2.0", "curl": "8.24.0", "ssl": "OpenSSL/3.5.10",
        "libssh": "libssh2/1.11.1", "nghttp2": "1.72.0", "http2": true, "aes_hw": true,
        "protocols": ["ftp", "ftps", "http", "https", "scp", "sftp"]})
}

/// A complete answer with a small file.
pub fn small(data: &str) -> Vec<Frame> {
    vec![
        Frame::Head(json!({"status": 200, "length": data.len(),
            "headers": ["HTTP/1.1 200 OK", format!("Content-Length: {}", data.len())]})),
        Frame::Data(data.as_bytes().to_vec()),
        Frame::End("done".into()),
    ]
}

/// A transfer that did not get to an answer.
pub fn failed(result: Value) -> Vec<Frame> {
    vec![Frame::End(result)]
}

enum Order {
    Write(u64, u64, OwnedFd),
    Shorten(u64),
    Cancel,
}

async fn play<F: Future<Output = Vec<Frame>> + Send>(
    link: UnixStream,
    requests: Arc<Mutex<Vec<Value>>>,
    answer: Arc<impl Fn(usize, Value) -> F + Send + Sync + 'static>,
) {
    let link = Arc::new(link);
    let (say, mut queue) = mpsc::unbounded_channel::<Value>();
    let writer = link.clone();
    tokio::spawn(async move {
        while let Some(message) = queue.recv().await {
            let text = message.to_string().into_bytes();
            let length = u32::try_from(text.len()).unwrap().to_be_bytes();
            let mut rest = &[&length[..], &text].concat()[..];
            while !rest.is_empty() {
                if writer.writable().await.is_err() {
                    return;
                }
                let flags = SendFlags::DONTWAIT | SendFlags::NOSIGNAL;
                let sent = writer.try_io(Interest::WRITABLE, || Ok(send(&writer, rest, flags)?));
                match sent {
                    Ok(sent) => rest = &rest[sent..],
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(_) => return,
                }
            }
        }
    });

    let mut inbox = Inbox::default();
    let mut open = HashMap::<u64, mpsc::UnboundedSender<Order>>::new();
    while let Some(message) = inbox.next(&link).await {
        let (kind, value) = message.as_object().unwrap().iter().next().unwrap();
        let number = |name: &str| value[name].as_u64().unwrap();
        let tell = |order| {
            if let Some(orders) = open.get(&number("id")) {
                let _ = orders.send(order);
            }
        };
        match kind.as_str() {
            "hello" => {
                inbox.files.pop_front().unwrap();
                say.send(json!({"hello": about()})).unwrap();
            }
            "start" => {
                let count = {
                    let mut requests = requests.lock().unwrap();
                    requests.push(value.clone());
                    requests.len() - 1
                };
                let (tell, orders) = mpsc::unbounded_channel();
                open.insert(number("id"), tell);
                let (answer, request, say) = (answer.clone(), value.clone(), say.clone());
                tokio::spawn(async move {
                    let frames = answer(count, request.clone()).await;
                    Stage::new(&request, orders, say).act(frames).await;
                });
            }
            "write" => {
                let file = inbox.files.pop_front().unwrap();
                tell(Order::Write(number("from"), number("to"), file));
            }
            "shorten" => tell(Order::Shorten(number("to"))),
            "cancel" => tell(Order::Cancel),
            "ping" => say.send(json!({"pong": value})).unwrap(),
            _ => {}
        }
    }
}

/// What came on the link, with the files.
#[derive(Default)]
struct Inbox {
    bytes: Vec<u8>,
    files: VecDeque<OwnedFd>,
}

impl Inbox {
    async fn next(&mut self, link: &UnixStream) -> Option<Value> {
        loop {
            if let Some((length, rest)) = self.bytes.split_first_chunk() {
                let length = u32::from_be_bytes(*length) as usize;
                if rest.len() >= length {
                    let message = serde_json::from_slice(&rest[..length]).unwrap();
                    self.bytes.drain(..4 + length);
                    return Some(message);
                }
            }
            link.readable().await.ok()?;
            let mut part = [0; 65536];
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(16))];
            let mut control = RecvAncillaryBuffer::new(&mut space);
            let received = link.try_io(Interest::READABLE, || {
                let mut parts = [IoSliceMut::new(&mut part)];
                Ok(recvmsg(link, &mut parts, &mut control, RecvFlags::DONTWAIT)?.bytes)
            });
            match received {
                Ok(0) => return None,
                Ok(n) => self.bytes.extend(&part[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(_) => return None,
            }
            for message in control.drain() {
                if let RecvAncillaryMessage::ScmRights(files) = message {
                    self.files.extend(files);
                }
            }
        }
    }
}

/// One transfer.
struct Stage {
    id: u64,
    only_head: bool,
    orders: mpsc::UnboundedReceiver<Order>,
    say: mpsc::UnboundedSender<Value>,
    file: Option<(u64, u64, File)>,
    written: u64,
    is_cancelled: bool,
}

impl Stage {
    fn new(
        request: &Value,
        orders: mpsc::UnboundedReceiver<Order>,
        say: mpsc::UnboundedSender<Value>,
    ) -> Stage {
        Stage {
            id: request["id"].as_u64().unwrap(),
            only_head: request["head"] == true,
            orders,
            say,
            file: None,
            written: 0,
            is_cancelled: false,
        }
    }

    fn say(&self, message: Value) {
        let _ = self.say.send(message);
    }

    fn end(&self, result: &Value) {
        self.say(
            json!({"end": {"id": self.id, "received": self.written, "written": self.written,
            "result": result}}),
        );
    }

    fn take(&mut self, order: Order) {
        match order {
            Order::Write(from, to, file) => self.file = Some((from, to, file.into())),
            Order::Cancel => self.is_cancelled = true,
            Order::Shorten(to) => {
                let (from, end, _) = self.file.as_mut().unwrap();
                if to - *from >= self.written {
                    *end = to;
                }
                let to = *end;
                self.say(json!({"shortened": {"id": self.id, "to": to}}));
            }
        }
    }

    /// Whether there is a file, which it waits for.
    async fn has_file(&mut self) -> bool {
        while let Ok(order) = self.orders.try_recv() {
            self.take(order);
        }
        while self.file.is_none() && !self.is_cancelled {
            let Some(order) = self.orders.recv().await else {
                return false;
            };
            self.take(order);
        }
        !self.is_cancelled
    }

    async fn act(mut self, frames: Vec<Frame>) {
        for frame in frames {
            match frame {
                Frame::Head(fields) => {
                    let mut head = json!({"id": self.id, "status": 0, "headers": [],
                        "length": null, "time": null});
                    for (name, value) in fields.as_object().unwrap() {
                        head[name] = value.clone();
                    }
                    self.say(json!({"head": head}));
                }
                Frame::Data(_) if self.only_head => {}
                Frame::Data(data) => {
                    if !self.has_file().await {
                        break;
                    }
                    let (from, to, file) = self.file.as_ref().unwrap();
                    let at = from + self.written;
                    let room = usize::try_from(to - at).unwrap();
                    let part = &data[..data.len().min(room)];
                    file.write_all_at(part, at).unwrap();
                    self.written += part.len() as u64;
                    let n = self.written;
                    self.say(json!({"progress": [[self.id, n, n]]}));
                }
                Frame::End(result) => {
                    let is_good = result == "done" && !self.only_head;
                    if is_good && !self.has_file().await {
                        break;
                    }
                    return self.end(&result);
                }
                Frame::Raw(message) => self.say(message),
                Frame::Door(door) => door.pass().await,
            }
        }
        // It says nothing more unless it is told to end
        while !self.is_cancelled {
            let Some(order) = self.orders.recv().await else {
                return;
            };
            self.take(order);
        }
        self.end(&"cancelled".into());
    }
}
