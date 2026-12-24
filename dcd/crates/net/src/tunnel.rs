use std::io;
use std::net::IpAddr;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

use crate::dial::STEP;
use crate::error::{ErrorKind, SocksError};
use crate::proxy::{Proxy, join_host_port};

/// What an HTTP proxy may answer to CONNECT.
const MAX_HEAD: usize = 16 << 10;

/// Asks the HTTP proxy at the other end for a tunnel. Afterwards the stream
/// leads to the target.
pub(crate) async fn http_connect<S>(
    stream: &mut S,
    proxy: &Proxy,
    host: &str,
    port: u16,
    user_agent: Option<&str>,
) -> Result<(), ErrorKind>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let target = join_host_port(host, port);
    let mut request = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if let Some(agent) = user_agent {
        request += &format!("User-Agent: {agent}\r\n");
    }
    if let Some(login) = proxy.basic() {
        request += &format!("Proxy-Authorization: {login}\r\n");
    }
    request += "\r\n";
    let talk = async {
        stream
            .write_all(request.as_bytes())
            .await
            .map_err(|_| ErrorKind::ProxyUnreachable)?;
        let head = read_head(stream).await?;
        match status(&head) {
            Some(200) => Ok(()),
            Some(status) => Err(ErrorKind::TunnelRefused { port, status }),
            None => Err(ErrorKind::ProxyUnreachable),
        }
    };
    timeout(STEP, talk)
        .await
        .unwrap_or(Err(ErrorKind::TimedOut))
}

/// Reads up to the empty line. Nothing may follow it: before anything was sent
/// through the tunnel, only the proxy itself can have written that.
async fn read_head(stream: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>, ErrorKind> {
    let mut head = Vec::with_capacity(512);
    loop {
        match stream.read_buf(&mut head).await {
            Ok(0) | Err(_) => return Err(ErrorKind::ProxyUnreachable),
            Ok(_) => {}
        }
        if let Some(end) = end_of_head(&head) {
            return if end == head.len() {
                Ok(head)
            } else {
                Err(ErrorKind::ProxySpokeFirst)
            };
        }
        if head.len() > MAX_HEAD {
            return Err(ErrorKind::HeadTooLarge);
        }
    }
}

/// Where the first empty line ends; lines may end without a carriage return.
fn end_of_head(head: &[u8]) -> Option<usize> {
    let mut start = 0;
    for (i, _) in head.iter().enumerate().filter(|(_, c)| **c == b'\n') {
        if start > 0 && matches!(&head[start..i], b"" | b"\r") {
            return Some(i + 1);
        }
        start = i + 1;
    }
    None
}

fn status(head: &[u8]) -> Option<u16> {
    let rest = head.strip_prefix(b"HTTP/1.")?;
    match rest {
        [b'0' | b'1', b' ', code @ ..] => {
            let (code, after) = code.split_at_checked(3)?;
            let ended = matches!(after.first(), Some(b' ' | b'\r' | b'\n'));
            let digits = code.iter().all(u8::is_ascii_digit);
            (ended && digits).then(|| std::str::from_utf8(code).ok()?.parse().ok())?
        }
        _ => None,
    }
}

const CONNECT: u8 = 1;
const UDP_ASSOCIATE: u8 = 3;

/// Asks the SOCKS5 proxy at the other end for a connection to the target. A
/// host that is no IP address is resolved by the proxy.
pub(crate) async fn socks_connect<S>(
    stream: &mut S,
    proxy: &Proxy,
    host: &str,
    port: u16,
) -> Result<(), ErrorKind>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let talk = async {
        // Before the login is sent
        let target = socks_address(host, port)?;
        greet(stream, proxy).await?;
        ask(stream, CONNECT, &target).await
    };
    in_time(talk).await.map(|_| ())
}

/// Whether the SOCKS5 proxy at the other end relays UDP: it names a port for it.
pub(crate) async fn socks_udp<S>(stream: &mut S, proxy: &Proxy) -> Result<bool, ErrorKind>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let talk = async {
        greet(stream, proxy).await?;
        ask(stream, UDP_ASSOCIATE, &[1, 0, 0, 0, 0, 0, 0]).await
    };
    in_time(talk).await.map(|port| port > 0)
}

async fn in_time<T>(talk: impl Future<Output = Result<T, SocksError>>) -> Result<T, ErrorKind> {
    timeout(STEP, talk)
        .await
        .unwrap_or(Err(SocksError::TimedOut))
        .map_err(ErrorKind::Socks)
}

/// A target as SOCKS5 writes it: the kind, the address or the name, the port.
pub(crate) fn socks_address(host: &str, port: u16) -> Result<Vec<u8>, SocksError> {
    let mut out = match host.parse::<IpAddr>().map(|ip| ip.to_canonical()) {
        Ok(IpAddr::V4(ip)) => [&[1], &ip.octets()[..]].concat(),
        Ok(IpAddr::V6(ip)) => [&[4], &ip.octets()[..]].concat(),
        Err(_) => [&[3], &counted(host)?[..]].concat(),
    };
    out.extend(port.to_be_bytes());
    Ok(out)
}

/// A text with its length in front. A longer one would be cut to its last bits,
/// and the proxy would read the rest as something else.
fn counted(text: &str) -> Result<Vec<u8>, SocksError> {
    let len = u8::try_from(text.len()).map_err(|_| SocksError::TooLong)?;
    Ok([&[len], text.as_bytes()].concat())
}

fn failed(_: io::Error) -> SocksError {
    SocksError::Failed
}

async fn greet<S>(stream: &mut S, proxy: &Proxy) -> Result<(), SocksError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let login = proxy.login();
    let hello: &[u8] = if login.is_some() {
        &[5, 2, 0, 2]
    } else {
        &[5, 1, 0]
    };
    stream.write_all(hello).await.map_err(failed)?;
    let mut answer = [0; 2];
    stream.read_exact(&mut answer).await.map_err(failed)?;
    let (user, password) = match (answer, login) {
        ([5, 0], _) => return Ok(()),
        ([5, 2], Some(login)) => login,
        ([5, 2 | 0xff], None) => return Err(SocksError::LoginNeeded),
        ([5, _], _) => return Err(SocksError::Method),
        _ => return Err(SocksError::Version),
    };
    let login = [&[1], &counted(user)?[..], &counted(password)?[..]].concat();
    stream.write_all(&login).await.map_err(failed)?;
    stream.read_exact(&mut answer).await.map_err(failed)?;
    match answer {
        [1, 0] => Ok(()),
        [1, _] => Err(SocksError::LoginFailed),
        _ => Err(SocksError::LoginVersion),
    }
}

/// Sends a command and returns the port of the answer. The answer is read to
/// its end, and to no byte more: what follows comes from the target.
async fn ask<S>(stream: &mut S, command: u8, target: &[u8]) -> Result<u16, SocksError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    stream
        .write_all(&[&[5, command, 0], target].concat())
        .await
        .map_err(failed)?;
    let mut head = [0; 4];
    stream.read_exact(&mut head).await.map_err(failed)?;
    let len = match head {
        [5, 0, _, 1] => 4,
        [5, 0, _, 4] => 16,
        [5, 0, _, 3] => usize::from(stream.read_u8().await.map_err(failed)?),
        [5, 0, _, _] => return Err(SocksError::Failed),
        [5, reply, ..] => return Err(SocksError::Reply(reply)),
        _ => return Err(SocksError::Version),
    };
    let mut address = [0; 255];
    stream
        .read_exact(&mut address[..len])
        .await
        .map_err(failed)?;
    stream.read_u16().await.map_err(failed)
}
