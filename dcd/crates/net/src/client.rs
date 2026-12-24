use std::fmt;
use std::io::Write;
use std::net::IpAddr;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use bytes::Bytes;
use dcd_compat::url::Url;
use flate2::write::MultiGzDecoder;
use http::header::{CONTENT_ENCODING, CONTENT_LENGTH, HeaderMap, HeaderValue};
use http::{Method, StatusCode};
use http_body_util::BodyExt;
use hyper::body::{Body, Incoming};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout_at};

use crate::certificate::provider;
use crate::dial::{dial, dial_tls, handshake};
use crate::error::{CertificateProblem, Error, ErrorKind, SocksError};
use crate::policy::{Caller, Lookup, OwnAddresses, Purpose, Reach, Rules, system_lookup};
use crate::pool::{Connection, Key, Pool};
use crate::proxy::{Proxies, Proxy, ProxyKind, ProxyProblem};
use crate::request::{Endpoint, Request, USER_AGENT_DEFAULT};
use crate::roots::Roots;
use crate::tunnel::{http_connect, socks_connect, socks_udp};
use crate::verify::Verifier;

/// The headers of an answer, all together.
const MAX_HEAD: usize = 256 << 10;
const MAX_HEADERS: usize = 256;

/// The way to other machines. Copies share their connections.
#[derive(Clone)]
pub struct Net(Arc<Inner>);

struct Inner {
    rules: Rules,
    tls: Arc<ClientConfig>,
    roots: Roots,
    proxies: RwLock<Arc<Proxies>>,
    pool: Arc<Pool>,
}

impl fmt::Debug for Net {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Net")
    }
}

/// Where a request may go, for a program that connects by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub reach: Reach,
    pub proxy: Option<Proxy>,
    /// The addresses that were checked, and the only ones to be used, in the
    /// order in which to try them; a proxy gets the first. Empty when nobody
    /// may be asked for them, or nothing is to be checked: then the name goes
    /// to the resolver, or to the proxy.
    pub addresses: Vec<IpAddr>,
}

/// What a test of a proxy found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProxyTest {
    /// The address other machines see.
    pub address: Option<IpAddr>,
    /// Whether a SOCKS5 proxy relays UDP.
    pub udp: Option<bool>,
}

trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

/// A connection, and the address of the server unless a proxy found it.
type Way = (Box<dyn Io>, Option<IpAddr>);

impl Connection {
    async fn over((stream, at): Way) -> Result<Connection, ErrorKind> {
        let (sender, driver) = http1::Builder::new()
            .title_case_headers(true)
            .max_headers(MAX_HEADERS)
            .max_header_size(MAX_HEAD)
            .max_buf_size(2 * MAX_HEAD)
            .handshake(TokioIo::new(stream))
            .await
            .map_err(|e| answer_error(&e))?;
        let driver = tokio::spawn(async move {
            // Whoever waits for the answer gets the error
            let _ = driver.await;
        });
        Ok(Connection {
            at,
            sender,
            driver: driver.abort_handle(),
        })
    }
}

impl Net {
    pub fn new(roots: Roots) -> Net {
        Net::with(
            roots,
            system_lookup(),
            Arc::new(dcd_sys::interface_addresses),
        )
    }

    /// With another resolver, and with other addresses for this NAS: for tests.
    pub fn with(roots: Roots, lookup: Lookup, own: OwnAddresses) -> Net {
        let versions = [&rustls::version::TLS13, &rustls::version::TLS12];
        let mut tls = ClientConfig::builder_with_provider(Arc::new(provider()))
            .with_protocol_versions(&versions)
            .expect("ring has what both versions need")
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Verifier::new(roots.clone())))
            .with_no_client_auth();
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        Net(Arc::new(Inner {
            rules: Rules::new(lookup, own),
            tls: Arc::new(tls),
            roots,
            proxies: RwLock::default(),
            pool: Arc::default(),
        }))
    }

    pub(crate) fn rules(&self) -> &Rules {
        &self.0.rules
    }

    #[cfg(test)]
    pub(crate) fn idle_connections(&self) -> usize {
        self.0.pool.len()
    }

    pub fn roots(&self) -> &Roots {
        &self.0.roots
    }

    /// Takes over the proxies from the settings. Idle connections made with the
    /// former ones are closed.
    pub fn set_proxies(&self, proxies: Proxies) {
        *self
            .0
            .proxies
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Arc::new(proxies);
        self.0.pool.clear();
    }

    pub fn proxies(&self) -> Arc<Proxies> {
        self.0
            .proxies
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Which rules apply, and which proxy. After a redirect an address without a
    /// rule of its own is asked for through the `former` proxy.
    fn way(
        &self,
        caller: Caller,
        purpose: &Purpose,
        url: &Url,
        host: &str,
        former: Option<&Proxy>,
    ) -> Result<(Reach, Option<Proxy>), ErrorKind> {
        let found = self.proxies().find(&purpose.proxy(caller), &url.to_bytes());
        let proxy = match (former, found) {
            (Some(proxy), Ok(None) | Err(ErrorKind::Proxy(ProxyProblem::Required))) => {
                Some(proxy.clone())
            }
            (_, found) => found?,
        };
        Ok((purpose.reach(caller, host), proxy))
    }

    /// The addresses to connect to, or to hand to the proxy.
    async fn addresses(
        &self,
        reach: Reach,
        proxy: Option<&Proxy>,
        to: &Endpoint,
    ) -> Result<Vec<IpAddr>, ErrorKind> {
        let rules = &self.0.rules;
        match proxy.map(Proxy::kind) {
            Some(_) if reach == Reach::Open => Ok(Vec::new()),
            // Asking a resolver here would tell it the name, which this kind of
            // proxy is there to avoid
            Some(ProxyKind::Socks5RemoteDns) => Ok(rules
                .literal(reach, &to.host, &to.port_text)?
                .into_iter()
                .collect()),
            _ => rules.resolve(reach, &to.host, &to.port_text).await,
        }
    }

    /// Checks where a download goes, for the engine that connects by itself.
    /// FTP and SFTP addresses are taken too.
    pub async fn target(
        &self,
        caller: Caller,
        purpose: &Purpose,
        url: impl AsRef<[u8]>,
    ) -> Result<Target, Error> {
        let mut url = Url::parse(url).map_err(|_| Error::new("", ErrorKind::BadUrl))?;
        let scheme = url.scheme.clone();
        if scheme != "https" {
            url.scheme = "http".to_owned();
        }
        let to = Endpoint::of(&url).map_err(|kind| Error::new("", kind))?;
        url.scheme = scheme;
        let find = async {
            let (reach, proxy) = self.way(caller, purpose, &url, &to.host, None)?;
            let addresses = self.addresses(reach, proxy.as_ref(), &to).await?;
            Ok(Target {
                reach,
                proxy,
                addresses,
            })
        };
        find.await.map_err(|kind| Error::new(to.host.clone(), kind))
    }

    /// Sends a request and returns when the headers of the answer are there.
    /// Dropping the future or the answer closes the connection.
    pub async fn send(&self, request: &Request) -> Result<Response, Error> {
        let until = Instant::now() + request.timeout;
        let sent = timeout_at(until, self.exchange(request, until)).await;
        sent.unwrap_or(Err(ErrorKind::TimedOut))
            .map_err(|kind| Error::new(request.to.host.clone(), kind))
    }

    async fn exchange(&self, request: &Request, until: Instant) -> Result<Response, ErrorKind> {
        let to = &request.to;
        let (caller, former) = (request.caller, request.former.as_ref());
        let (reach, proxy) = self.way(caller, &request.purpose, &request.url, &to.host, former)?;
        // Only there the proxy reads the request; it could resolve the name to
        // another address than the one checked here
        let through = proxy
            .as_ref()
            .filter(|p| p.kind() == ProxyKind::Http && reach == Reach::Open && !to.https);
        let keep = request.purpose.keeps_connections();
        let (https, host, port) = (to.https, to.host.to_ascii_lowercase(), to.port);
        let key = Key {
            reach,
            proxy: proxy.clone(),
            https,
            host,
            port,
        };
        let home = || keep.then(|| (self.0.pool.clone(), key.clone()));

        if keep && let Some(mut connection) = self.0.pool.take(&key).await {
            let sent = connection
                .sender
                .try_send_request(request.message(through)?)
                .await;
            match sent {
                Ok(answer) => {
                    let answer = Response::new(request, answer, connection, home(), until);
                    return Ok(Response { proxy, ..answer });
                }
                Err(mut e) => {
                    // The server may have closed it a moment ago. What did not
                    // reach it, or does no harm twice, is sent again
                    let unsent = e.take_message().is_some();
                    let repeatable = matches!(request.method, Method::GET | Method::HEAD);
                    let kind = answer_error(e.error());
                    if !(unsent || repeatable && kind == ErrorKind::Interrupted) {
                        return Err(kind);
                    }
                }
            }
        }

        let mut connection = self.open(reach, proxy.as_ref(), to).await?;
        let answer = connection
            .sender
            .send_request(request.message(through)?)
            .await;
        let answer = answer.map_err(|e| answer_error(&e))?;
        let answer = Response::new(request, answer, connection, home(), until);
        Ok(Response { proxy, ..answer })
    }

    /// Sends a request over IPv4 and without a proxy, whatever the settings say:
    /// for a service that is to see the address of the NAS itself.
    pub async fn send_directly(&self, request: &Request) -> Result<Response, Error> {
        let until = Instant::now() + request.timeout;
        let to = &request.to;
        let exchange = async {
            let reach = request.purpose.reach(request.caller, &to.host);
            let found = self.0.rules.resolve(reach, &to.host, &to.port_text).await?;
            let addresses = Vec::from_iter(found.into_iter().filter(IpAddr::is_ipv4));
            if addresses.is_empty() {
                return Err(ErrorKind::NoAddress);
            }
            let mut connection = Connection::over(self.dial(&addresses, to).await?).await?;
            let answer = connection.sender.send_request(request.message(None)?);
            let answer = answer.await.map_err(|e| answer_error(&e))?;
            Ok(Response::new(request, answer, connection, None, until))
        };
        let sent = timeout_at(until, exchange).await;
        sent.unwrap_or(Err(ErrorKind::TimedOut))
            .map_err(|kind| Error::new(to.host.clone(), kind))
    }

    async fn open(
        &self,
        reach: Reach,
        proxy: Option<&Proxy>,
        to: &Endpoint,
    ) -> Result<Connection, ErrorKind> {
        Connection::over(self.stream(reach, proxy, to).await?).await
    }

    /// Connects, through the proxy if there is one, and encrypts for https.
    async fn stream(
        &self,
        reach: Reach,
        proxy: Option<&Proxy>,
        to: &Endpoint,
    ) -> Result<Way, ErrorKind> {
        let addresses = self.addresses(reach, proxy, to).await?;
        let Some(proxy) = proxy else {
            return self.dial(&addresses, to).await;
        };
        let name = to.https.then(|| server_name(&to.host)).transpose()?;
        let forwards = proxy.kind() == ProxyKind::Http && reach == Reach::Open && !to.https;
        let stream = if forwards {
            self.reach_proxy(proxy).await?
        } else {
            self.tunnel(proxy, &addresses, to).await?
        };
        let stream: Box<dyn Io> = match name {
            Some(name) => Box::new(handshake(stream, &self.0.tls, &name).await?),
            None => Box::new(stream),
        };
        // The tunnel is to that one
        Ok((stream, addresses.first().copied()))
    }

    /// Connects to one of these addresses, and encrypts for https.
    async fn dial(&self, addresses: &[IpAddr], to: &Endpoint) -> Result<Way, ErrorKind> {
        let at = |stream: &TcpStream| stream.peer_addr().ok().map(|at| at.ip());
        if to.https {
            let name = server_name(&to.host)?;
            let stream = dial_tls(addresses, to.port, &self.0.tls, &name).await?;
            let at = at(stream.get_ref().0);
            return Ok((Box::new(stream), at));
        }
        let stream = dial(addresses, to.port).await?;
        let at = at(&stream);
        Ok((Box::new(stream), at))
    }

    /// The proxy itself is not checked: the administrator chose it, and it often
    /// is in the LAN or on this NAS.
    async fn reach_proxy(&self, proxy: &Proxy) -> Result<TcpStream, ErrorKind> {
        let find = async {
            let found = self.0.rules.resolve(Reach::Open, proxy.host(), "").await?;
            dial(&found, proxy.port()).await
        };
        find.await.map_err(|kind| match (proxy.kind(), kind) {
            (ProxyKind::Http, _) => ErrorKind::ProxyUnreachable,
            (_, ErrorKind::TimedOut) => ErrorKind::Socks(SocksError::TimedOut),
            _ => ErrorKind::Socks(SocksError::Failed),
        })
    }

    /// A tunnel to the first of the checked addresses, or to the name when there
    /// are none. When the proxy refuses, that is the end of it.
    async fn tunnel(
        &self,
        proxy: &Proxy,
        checked: &[IpAddr],
        to: &Endpoint,
    ) -> Result<TcpStream, ErrorKind> {
        let mut stream = self.reach_proxy(proxy).await?;
        let address = checked.first().map(IpAddr::to_string);
        let host = address.as_deref().unwrap_or(&to.host);
        match proxy.kind() {
            ProxyKind::Http => {
                let agent = address.is_none().then_some(USER_AGENT_DEFAULT);
                http_connect(&mut stream, proxy, host, to.port, agent).await?;
            }
            ProxyKind::Socks5 | ProxyKind::Socks5RemoteDns => {
                socks_connect(&mut stream, proxy, host, to.port).await?;
            }
        }
        Ok(stream)
    }

    /// Connects to the host and port of a URL without sending anything: for
    /// somebody whose bytes are passed on as they are.
    pub async fn connect(
        &self,
        caller: Caller,
        purpose: &Purpose,
        url: impl AsRef<[u8]>,
    ) -> Result<TcpStream, Error> {
        let url = Url::parse(url).map_err(|_| Error::new("", ErrorKind::BadUrl))?;
        let to = Endpoint::of(&url).map_err(|kind| Error::new("", kind))?;
        let connect = async {
            let (reach, proxy) = self.way(caller, purpose, &url, &to.host, None)?;
            let addresses = self.addresses(reach, proxy.as_ref(), &to).await?;
            match &proxy {
                Some(proxy) => self.tunnel(proxy, &addresses, &to).await,
                None => dial(&addresses, to.port).await,
            }
        };
        connect
            .await
            .map_err(|kind| Error::new(to.host.clone(), kind))
    }

    /// Asks a public service through the proxy which address it sees.
    pub async fn test_proxy(&self, proxy: &Proxy) -> Result<ProxyTest, Error> {
        self.test_proxy_with(proxy, "https://api.ipify.org").await
    }

    pub(crate) async fn test_proxy_with(
        &self,
        proxy: &Proxy,
        service: &str,
    ) -> Result<ProxyTest, Error> {
        let request = Request::get(service, Caller::System, Purpose::Project)?.limit(100);
        let host = request.to.host.clone();
        let until = Instant::now() + Duration::from_secs(20);
        let ask = async {
            let mut connection = self.open(Reach::Open, Some(proxy), &request.to).await?;
            let through = Some(proxy).filter(|p| p.kind() == ProxyKind::Http && !request.to.https);
            let answer = connection
                .sender
                .send_request(request.message(through)?)
                .await;
            let answer = answer.map_err(|e| answer_error(&e))?;
            Ok(Response::new(&request, answer, connection, None, until))
        };
        let answer = timeout_at(until, ask)
            .await
            .unwrap_or(Err(ErrorKind::TimedOut));
        let text = answer
            .map_err(|kind| Error::new(host, kind))?
            .beginning()
            .await?;
        let address = std::str::from_utf8(&text)
            .ok()
            .and_then(|t| t.trim().parse().ok());
        let udp = match proxy.kind() {
            ProxyKind::Http => None,
            _ => Some(match self.reach_proxy(proxy).await {
                Ok(mut stream) => socks_udp(&mut stream, proxy).await.unwrap_or(false),
                Err(_) => false,
            }),
        };
        Ok(ProxyTest { address, udp })
    }
}

fn server_name(host: &str) -> Result<ServerName<'static>, ErrorKind> {
    let host = host.strip_suffix('.').unwrap_or(host).to_owned();
    // An odd spelling of an address, which no certificate can be for
    let other = |_| ErrorKind::Certificate(CertificateProblem::OtherName);
    ServerName::try_from(host).map_err(other)
}

/// What an error between the request and the end of the answer means.
fn answer_error(e: &hyper::Error) -> ErrorKind {
    if e.is_parse_too_large() {
        ErrorKind::HeadTooLarge
    } else if e.is_parse() {
        ErrorKind::BadAnswer
    } else {
        ErrorKind::Interrupted
    }
}

/// An answer, of which the body is still to be read.
pub struct Response {
    pub status: StatusCode,
    pub headers: HeaderMap,
    /// The size of the body, when it is known before it has been read.
    pub length: Option<u64>,
    /// What it came through.
    pub(crate) proxy: Option<Proxy>,
    /// Which address answered, unless a proxy found it.
    pub at: Option<IpAddr>,
    host: String,
    until: Instant,
    incoming: Incoming,
    packed: Option<MultiGzDecoder<Vec<u8>>>,
    /// Packed data that has arrived and is not unpacked yet.
    input: Bytes,
    /// Bytes from the connection, and bytes given to the caller.
    read: u64,
    given: u64,
    limit: u64,
    state: State,
    connection: Option<Connection>,
    /// Where the connection goes when it can be used again.
    home: Option<(Arc<Pool>, Key)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Open,
    /// Everything is read.
    Done,
    /// The limit is reached and there is more.
    Cut,
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} from {}", self.status, self.host)
    }
}

impl Response {
    fn new(
        request: &Request,
        answer: http::Response<Incoming>,
        connection: Connection,
        home: Option<(Arc<Pool>, Key)>,
        until: Instant,
    ) -> Response {
        let (parts, incoming) = answer.into_parts();
        let mut headers = parts.headers;
        let gzip = |v: &HeaderValue| v.as_bytes().eq_ignore_ascii_case(b"gzip");
        let packed = request.unpacks() && headers.get(CONTENT_ENCODING).is_some_and(gzip);
        if packed {
            headers.remove(CONTENT_ENCODING);
            headers.remove(CONTENT_LENGTH);
        }
        let length = incoming.size_hint().exact();
        Response {
            status: parts.status,
            headers,
            length: length.filter(|_| !packed && request.method != Method::HEAD),
            proxy: None,
            at: connection.at,
            host: request.to.host.clone(),
            until,
            incoming,
            packed: packed.then(|| MultiGzDecoder::new(Vec::new())),
            input: Bytes::new(),
            read: 0,
            given: 0,
            limit: request.limit,
            state: State::Open,
            connection: Some(connection),
            home,
        }
    }

    fn error(&self, kind: ErrorKind) -> Error {
        Error::new(self.host.clone(), kind)
    }

    /// The next piece of the body, `None` after the last one. A body that is
    /// larger than the request allows ends with an error; what is within the
    /// limit is returned before it.
    pub async fn chunk(&mut self) -> Result<Option<Bytes>, Error> {
        loop {
            match self.state {
                State::Done => return Ok(None),
                State::Cut => return Err(self.error(ErrorKind::TooLarge)),
                State::Open => {}
            }
            let piece = if self.input.is_empty() {
                let frame = match timeout_at(self.until, self.incoming.frame()).await {
                    Ok(frame) => frame,
                    Err(_) => return Err(self.error(ErrorKind::TimedOut)),
                };
                match frame {
                    Some(Ok(frame)) => frame.into_data().unwrap_or_default(),
                    Some(Err(e)) => return Err(self.error(answer_error(&e))),
                    None => self.end()?,
                }
            } else {
                Bytes::new()
            };
            let piece = self.unpack(piece)?;
            let left = self.limit - self.given;
            let over = piece.len() as u64 > left || self.read > self.limit;
            let piece = if over {
                piece.slice(..piece.len().min(left as usize))
            } else {
                piece
            };
            self.given += piece.len() as u64;
            if over {
                self.state = State::Cut;
                self.connection = None;
            }
            if !piece.is_empty() {
                return Ok(Some(piece));
            }
        }
    }

    /// Unpacks a little at a time: a kilobyte can become a megabyte.
    fn unpack(&mut self, piece: Bytes) -> Result<Bytes, Error> {
        self.read += piece.len() as u64;
        if self.state == State::Done {
            return Ok(piece);
        }
        let Some(packed) = &mut self.packed else {
            return Ok(piece);
        };
        if self.input.is_empty() {
            self.input = piece;
        }
        let some = self.input.split_to(self.input.len().min(512));
        if packed.write_all(&some).is_err() {
            return Err(self.error(ErrorKind::BadEncoding));
        }
        Ok(std::mem::take(packed.get_mut()).into())
    }

    /// The connection has given the last byte. Returns what the unpacking still
    /// held back.
    fn end(&mut self) -> Result<Bytes, Error> {
        self.state = State::Done;
        if let (Some(connection), Some((pool, key))) = (self.connection.take(), self.home.take()) {
            pool.put(key, connection);
        }
        match self.packed.take() {
            // Nothing at all is an empty body, not a broken one
            Some(packed) if self.read > 0 => match packed.finish() {
                Ok(rest) => Ok(rest.into()),
                Err(_) => Err(self.error(ErrorKind::BadEncoding)),
            },
            _ => Ok(Bytes::new()),
        }
    }

    /// The whole body; an error when it is larger than the request allows.
    pub async fn bytes(mut self) -> Result<Vec<u8>, Error> {
        if self.length.is_some_and(|n| n > self.limit) {
            return Err(self.error(ErrorKind::TooLarge));
        }
        let mut out = Vec::new();
        while let Some(piece) = self.chunk().await? {
            out.extend_from_slice(&piece);
        }
        Ok(out)
    }

    /// The body as far as the request allows, without its end when it is larger.
    pub async fn beginning(mut self) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        loop {
            match self.chunk().await {
                Ok(Some(piece)) => out.extend_from_slice(&piece),
                Ok(None) => return Ok(out),
                Err(e) if *e.kind() == ErrorKind::TooLarge => return Ok(out),
                Err(e) => return Err(e),
            }
        }
    }
}
