use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use bytes::Bytes;
use dcd_compat::url::{Part, escape};
use dcd_logs::log;
use http::header::{CONNECTION, CONTENT_TYPE, HOST, USER_AGENT};
use http::{HeaderValue, Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

use crate::Qts;
use crate::answer::Answer;

/// Most of an answer that is read. What is behind it is of no interest.
const ANSWER: usize = 1 << 20;
const PICTURE: usize = 4 << 20;

/// What may be a session id of QTS. Anything else is never sent to it.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SessionId(String);

impl SessionId {
    pub fn new(text: &str) -> Option<SessionId> {
        let fine = |b: u8| b.is_ascii_alphanumeric() || b"-_.~+/=".contains(&b);
        let fits = (1..=128).contains(&text.len());
        (fits && text.bytes().all(fine)).then(|| SessionId(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Whoever has it is signed in, so it is not for logs.
impl fmt::Debug for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionId(..)")
    }
}

/// Whose session it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Login {
    pub user: String,
    pub admin: bool,
}

/// QTS said neither yes nor no, and why, for the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoAnswer(pub String);

impl fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoAnswer {}

/// A profile picture and its type, such as `image/png`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub kind: &'static str,
    pub data: Vec<u8>,
}

struct Answered {
    status: StatusCode,
    body: Vec<u8>,
    /// The connection did not break off before the end.
    whole: bool,
}

/// Who asks when no browser is behind it.
const OURSELVES: &str = "DownloadCenter";

struct Question<'a> {
    method: Method,
    path: &'a str,
    body: String,
    client: &'a str,
    agent: &'a str,
    most: usize,
}

impl Qts {
    /// Asks QTS whose session this is: `None` when it is over. `client` and
    /// `agent` are the browser's, for QTS's own records.
    pub async fn check_session(
        &self,
        id: &SessionId,
        client: &str,
        agent: &str,
    ) -> Result<Option<Login>, NoAnswer> {
        let question = Question {
            method: Method::POST,
            path: "/cgi-bin/authLogin.cgi",
            body: format!("service=1&sid={}", escape(id.as_str(), Part::Query)),
            client,
            agent,
            most: ANSWER,
        };
        let answer = self.authenticate(&question).await?;
        if !answer.usable() {
            return Err(NoAnswer(
                "the answer of authLogin.cgi says neither yes nor no".into(),
            ));
        }
        if !answer.passed() {
            return Ok(None);
        }
        if self.0.answer_seen.set(()).is_ok() {
            // For reports from versions of QTS that answer something else
            let names: Vec<&str> = answer.fields.keys().map(String::as_str).collect();
            log!("auth: sid answer elements: {}", names.join(","));
        }
        Ok(Some(Login {
            user: answer.user().to_owned(),
            admin: answer.is_admin(),
        }))
    }

    /// First over plain HTTP, which stays inside the NAS; when that fails, over
    /// QTS's port for encrypted connections.
    async fn authenticate(&self, question: &Question<'_>) -> Result<Answer, NoAnswer> {
        let first = self.answer(self.0.place.login_port, false, question).await;
        let Err(first) = first else { return first };
        let Some(port) = self.second_port().await else {
            return Err(first);
        };
        let second = self.answer(port, true, question).await;
        second.map_err(|second| NoAnswer(format!("{first}; {second}")))
    }

    async fn answer(
        &self,
        port: u16,
        tls: bool,
        question: &Question<'_>,
    ) -> Result<Answer, NoAnswer> {
        let refuse = |why: &str| NoAnswer(format!("port {port}: {why}"));
        let answered = self.ask(port, tls, question).await?;
        if answered.status != StatusCode::OK {
            return Err(refuse(&format!("HTTP {}", answered.status.as_u16())));
        }
        let answer = Answer::parse(&answered.body);
        // What is missing could be that the user is no administrator
        if !answered.whole && !answer.complete {
            return Err(refuse("the answer broke off"));
        }
        Ok(answer)
    }

    /// The picture QTS's desktop shows for the user of a session; `None` when
    /// there is none.
    pub async fn portrait(&self, id: &SessionId) -> Result<Option<Picture>, NoAnswer> {
        let sid = escape(id.as_str(), Part::Query);
        let question = Question {
            method: Method::GET,
            path: &format!(
                "/cgi-bin/userConfig.cgi?func=outputBgImgTh&imgbgName=portrait.jpg&sid={sid}"
            ),
            body: String::new(),
            client: "",
            agent: "",
            most: PICTURE,
        };
        let answered = self.ask(self.0.place.login_port, false, &question).await?;
        // Without a picture QTS answers with nothing or with a page
        let fine = answered.status == StatusCode::OK && answered.body.len() >= 64;
        let kind = picture_kind(&answered.body).filter(|_| fine);
        Ok(kind.map(|kind| Picture {
            kind,
            data: answered.body,
        }))
    }

    async fn ask(
        &self,
        port: u16,
        tls: bool,
        question: &Question<'_>,
    ) -> Result<Answered, NoAnswer> {
        let limit = self.0.place.answer_limit;
        let asked = timeout(limit, self.exchange(port, tls, question)).await;
        let asked = asked.unwrap_or_else(|_| Err("no answer in time".into()));
        asked.map_err(|why| NoAnswer(format!("port {port}: {why}")))
    }

    async fn exchange(
        &self,
        port: u16,
        tls: bool,
        question: &Question<'_>,
    ) -> Result<Answered, String> {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let stream = TcpStream::connect(address)
            .await
            .map_err(|e| e.to_string())?;
        // After connecting: the listener that is checked is then the one that
        // took the connection, not one that came a moment later
        let qts = self.clone();
        tokio::task::spawn_blocking(move || qts.trust(port))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|why| format!("nothing was sent: {why}"))?;
        if !tls {
            return converse(stream, port, question).await;
        }
        let config = self.0.tls.get_or_init(unverified).clone();
        let config = config.ok_or("TLS is not available")?;
        let name = ServerName::from(Ipv4Addr::LOCALHOST);
        let stream = TlsConnector::from(config).connect(name, stream).await;
        converse(stream.map_err(|e| e.to_string())?, port, question).await
    }
}

async fn converse(
    stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
    port: u16,
    question: &Question<'_>,
) -> Result<Answered, String> {
    let mut request = Request::builder()
        .method(question.method.clone())
        .uri(question.path)
        .header(HOST, format!("127.0.0.1:{port}"))
        .header(CONNECTION, "close");
    if question.method == Method::POST {
        request = request.header(CONTENT_TYPE, "application/x-www-form-urlencoded");
    }
    let agent = match question.agent {
        "" => OURSELVES,
        agent => agent,
    };
    for (name, value) in [
        ("x-forwarded-for", question.client),
        (USER_AGENT.as_str(), agent),
    ] {
        if let Ok(value) = HeaderValue::from_bytes(value.as_bytes())
            && !value.is_empty()
        {
            request = request.header(name, value);
        }
    }
    let body = Full::new(Bytes::from(question.body.clone()));
    let request = request.body(body).map_err(|e| e.to_string())?;

    let (mut sender, connection) = http1::Builder::new()
        .allow_obsolete_multiline_headers_in_responses(true)
        .allow_spaces_after_header_name_in_responses(true)
        .ignore_invalid_headers_in_responses(true)
        .handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    let talk = async {
        let mut response = sender
            .send_request(request)
            .await
            .map_err(|e| e.to_string())?;
        let (mut body, mut whole) = (Vec::new(), true);
        while let Some(frame) = response.body_mut().frame().await {
            let Ok(frame) = frame else {
                whole = false;
                break;
            };
            body.extend_from_slice(frame.data_ref().map_or(&[], |data| data));
            if body.len() >= question.most {
                body.truncate(question.most);
                break;
            }
        }
        Ok(Answered {
            status: response.status(),
            body,
            whole,
        })
    };
    // The connection ends with the answer, or when this is given up
    tokio::pin!(connection, talk);
    let mut connected = true;
    loop {
        tokio::select! {
            biased;
            _ = &mut connection, if connected => connected = false,
            answered = &mut talk => return answered,
        }
    }
}

/// What a picture is, by its first bytes: the types a browser may be told.
fn picture_kind(data: &[u8]) -> Option<&'static str> {
    match data {
        [0, 0, 1 | 2, 0, ..] => Some("image/x-icon"),
        [b'B', b'M', ..] => Some("image/bmp"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            b'V',
            b'P',
            ..,
        ] => Some("image/webp"),
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        _ => None,
    }
}

fn unverified() -> Option<Arc<ClientConfig>> {
    #[expect(
        deprecated,
        reason = "ring lacks post-quantum key exchange; the other provider needs CMake"
    )]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .ok()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Anyone(provider)))
        .with_no_client_auth();
    Some(Arc::new(config))
}

/// Takes any certificate: QTS's own is for the name the NAS has outside, or
/// for none. That it is QTS on the other side is known from who listens on the
/// port, and nothing leaves the NAS.
#[derive(Debug)]
struct Anyone(Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for Anyone {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_can_be_a_session_id() {
        for case in crate::vectors::cases("qts-session-id") {
            let text = crate::vectors::bytes(&case.input);
            let fine = std::str::from_utf8(&text).is_ok_and(|text| SessionId::new(text).is_some());
            assert_eq!(fine, case.output.unwrap(), "{}", case.name);
        }
    }

    #[test]
    fn a_session_id_does_not_show() {
        let id = SessionId::new("abcd1234").unwrap();
        assert_eq!(format!("{id:?}"), "SessionId(..)");
    }
}
