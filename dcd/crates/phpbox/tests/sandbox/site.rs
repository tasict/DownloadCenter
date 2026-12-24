//! A web site for tests, and a way to it through all rules: every name of
//! `example` is at a public address, which is reached through a proxy, and that
//! is the site itself. The tests in `src` use this file too.

use std::io;
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};

use dcd_net::{Net, Profile, Proxies, ProxyKind, Roots};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub struct Site {
    pub net: Net,
    asked: Arc<Mutex<Vec<(String, String)>>>,
}

pub const PUBLIC: &str = "93.184.215.14";

impl Site {
    /// `answer` gets a request with its body.
    pub async fn new(answer: impl Fn(&str) -> Vec<u8> + Send + Sync + 'static) -> Site {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (asked, answer) = (Arc::<Mutex<Vec<_>>>::default(), Arc::new(answer));
        let log = asked.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (log, answer) = (log.clone(), answer.clone());
                tokio::spawn(async move {
                    let _ = visit(stream, &log, &*answer).await;
                });
            }
        });
        Site {
            net: through(port),
            asked,
        }
    }

    /// The addresses it was asked at, and the requests.
    pub fn asked(&self) -> Vec<(String, String)> {
        self.asked.lock().unwrap().clone()
    }
}

/// Everything goes through the proxy at this port of the NAS.
pub fn through(port: u16) -> Net {
    let lookup = |host: String| -> dcd_net::LookupFuture {
        Box::pin(async move {
            let address = match host.as_str() {
                "nas.example" => "192.168.1.20",
                "loop.example" => "127.0.0.1",
                _ if host.ends_with(".example") => PUBLIC,
                _ => return Err(io::ErrorKind::NotFound.into()),
            };
            Ok(vec![address.parse::<IpAddr>().unwrap()])
        })
    };
    let roots = Roots::load(Path::new("/nonexistent"));
    let net = Net::with(roots, Arc::new(lookup), Arc::new(|| Ok(Vec::new())));
    let profile = Profile {
        id: "site".to_owned(),
        name: "site".to_owned(),
        kind: ProxyKind::Http,
        host: "127.0.0.1".to_owned(),
        port,
        user: String::new(),
        password: String::new(),
        sites: String::new(),
        no_proxy: String::new(),
        for_users: true,
    };
    net.set_proxies(Proxies {
        default: profile.id.clone(),
        profiles: vec![profile],
        notifications: String::new(),
        required_for_users: false,
    });
    net
}

async fn visit(
    mut stream: TcpStream,
    log: &Mutex<Vec<(String, String)>>,
    answer: &(dyn Fn(&str) -> Vec<u8> + Send + Sync),
) -> io::Result<()> {
    let connect = head(&mut stream).await?;
    let to = connect.split(' ').nth(1).unwrap_or_default().to_owned();
    stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await?;
    let mut request = head(&mut stream).await?;
    let length = request
        .lines()
        .find_map(|line| line.strip_prefix("Content-Length: "));
    if let Some(length) = length {
        let mut body = vec![0; length.parse().unwrap()];
        stream.read_exact(&mut body).await?;
        request += &String::from_utf8(body).unwrap();
    }
    log.lock().unwrap().push((to, request.clone()));
    stream.write_all(&answer(&request)).await?;
    stream.shutdown().await
}

/// Reads a request up to its body.
pub async fn head(stream: &mut TcpStream) -> io::Result<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await?);
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

pub fn ok(body: impl AsRef<[u8]>) -> Vec<u8> {
    let body = body.as_ref();
    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
    [head.as_bytes(), body].concat()
}
