//! A web server on the loopback network that notes what it is asked, and a
//! `Net` that knows only the names of the test. Other crates include this file
//! for their tests.

#![allow(dead_code)]

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};

use dcd_net::{Lookup, LookupFuture, Net, OwnAddresses, Roots};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// The addresses of the NAS of the tests.
pub const OWN: [&str; 3] = ["127.0.0.1", "::1", "10.77.0.1"];

pub fn no_roots() -> Roots {
    Roots::load(Path::new("/nonexistent"))
}

pub fn lookup(names: &[(&str, &[&str])]) -> Lookup {
    let names: HashMap<String, Vec<IpAddr>> = names
        .iter()
        .map(|(name, list)| {
            let list = list.iter().map(|ip| ip.parse().unwrap()).collect();
            ((*name).to_owned(), list)
        })
        .collect();
    Arc::new(move |host| {
        let found = names.get(&host).cloned();
        let found = found.ok_or_else(|| io::Error::other("no such host"));
        Box::pin(std::future::ready(found)) as LookupFuture
    })
}

pub fn own() -> OwnAddresses {
    Arc::new(|| Ok(OWN.iter().map(|ip| ip.parse().unwrap()).collect()))
}

pub fn net(names: &[(&str, &[&str])]) -> Net {
    Net::with(no_roots(), lookup(names), own())
}

/// A request as it arrived.
#[derive(Clone, Debug, Default)]
pub struct Asked {
    pub method: String,
    /// The path with the query.
    pub target: String,
    /// The names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Asked {
    pub fn header(&self, name: &str) -> Option<&str> {
        let found = self.headers.iter().find(|(known, _)| known == name);
        found.map(|(_, value)| value.as_str())
    }

    /// The path without the query.
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap()
    }

    /// Everything that was sent, to look for something in it.
    pub fn text(&self) -> String {
        format!("{self:?}")
    }

    /// The bytes a `Range` header asks for.
    pub fn range(&self) -> Option<(u64, u64)> {
        let (from, to) = self
            .header("range")?
            .strip_prefix("bytes=")?
            .split_once('-')?;
        Some((from.parse().ok()?, to.parse().ok()?))
    }
}

/// What is sent back, headers included.
#[derive(Clone, Debug)]
pub struct Answer(pub Vec<u8>);

impl Answer {
    pub fn new(status: u16, headers: &[(&str, &str)], body: impl AsRef<[u8]>) -> Answer {
        let body = body.as_ref();
        let mut text = format!("HTTP/1.1 {status} X\r\nConnection: close\r\n");
        for (name, value) in headers {
            text += &format!("{name}: {value}\r\n");
        }
        if !headers.iter().any(|(name, _)| *name == "Content-Length") {
            text += &format!("Content-Length: {}\r\n", body.len());
        }
        text += "\r\n";
        let mut all = text.into_bytes();
        all.extend_from_slice(body);
        Answer(all)
    }

    pub fn ok(body: impl AsRef<[u8]>) -> Answer {
        Answer::new(200, &[], body)
    }

    pub fn redirect(to: &str) -> Answer {
        Answer::new(302, &[("Location", to)], "")
    }
}

/// See the top of this file. It ends with the runtime of the test.
pub struct Server {
    pub at: SocketAddr,
    asked: Arc<Mutex<Vec<Asked>>>,
}

impl Server {
    pub async fn start(answer: impl Fn(&Asked) -> Answer + Send + Sync + 'static) -> Server {
        let answer = Arc::new(answer);
        Server::slow(move |asked| {
            let answer = answer(&asked);
            async move { answer }
        })
        .await
    }

    /// One whose answers can take a while.
    pub async fn slow<F>(answer: impl Fn(Asked) -> F + Send + Sync + 'static) -> Server
    where
        F: Future<Output = Answer> + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (log, answer) = (asked.clone(), Arc::new(answer));
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (log, answer) = (log.clone(), answer.clone());
                tokio::spawn(async move {
                    let mut stream = BufReader::new(stream);
                    if let Some(asked) = read(&mut stream).await {
                        log.lock().unwrap().push(asked.clone());
                        let Answer(answer) = answer(asked).await;
                        let _ = stream.write_all(&answer).await;
                        let _ = stream.shutdown().await;
                    }
                });
            }
        });
        Server { at, asked }
    }

    /// The address of something on this server.
    pub fn url(&self, target: &str) -> String {
        format!("http://{}{target}", self.at)
    }

    pub fn asked(&self) -> Vec<Asked> {
        self.asked.lock().unwrap().clone()
    }

    pub fn count(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

async fn read(stream: &mut BufReader<TcpStream>) -> Option<Asked> {
    let mut asked = Asked::default();
    let mut line = String::new();
    stream.read_line(&mut line).await.ok()?;
    let mut words = line.split_whitespace();
    asked.method = words.next()?.to_owned();
    asked.target = words.next()?.to_owned();
    loop {
        let mut line = String::new();
        stream.read_line(&mut line).await.ok()?;
        let Some((name, value)) = line.trim_end().split_once(':') else {
            break;
        };
        let value = value.trim().to_owned();
        asked.headers.push((name.to_ascii_lowercase(), value));
    }
    let length = asked.header("content-length").map(str::parse);
    let mut body = vec![0; length.map_or(0, Result::unwrap)];
    stream.read_exact(&mut body).await.ok()?;
    asked.body = String::from_utf8(body).unwrap();
    Some(asked)
}
