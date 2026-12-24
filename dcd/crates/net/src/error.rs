use std::fmt;
use std::io;

use crate::proxy::ProxyProblem;

/// Why a request failed: the host and a fixed reason. The URL, the headers and
/// what the other side wrote are not in it, so it can be logged, stored and
/// shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    host: String,
    kind: ErrorKind,
}

impl Error {
    pub(crate) fn new(host: impl Into<String>, kind: ErrorKind) -> Error {
        Error {
            host: host.into(),
            kind,
        }
    }

    /// The host the request was for; empty when the URL had none.
    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn kind(&self) -> &ErrorKind {
        &self.kind
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host.is_empty() {
            return self.kind.fmt(f);
        }
        write!(f, "{}: {}", self.host, self.kind)
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// Not an http or https address with a host.
    BadUrl,
    /// A header that cannot be sent.
    BadHeader,
    /// The rules refuse this address or name.
    AddressNotAllowed(String),
    /// The rules refuse this port.
    PortNotAllowed(String),
    /// The name is not known, or the resolver does not answer.
    NotResolved,
    /// The name is known and has no address.
    NoAddress,
    /// The proxy setting does not allow this request.
    Proxy(ProxyProblem),
    /// The proxy's own address cannot be used.
    BadProxy,
    ProxyUnreachable,
    /// The HTTP proxy does not open a tunnel to that port.
    TunnelRefused {
        port: u16,
        status: u16,
    },
    /// The HTTP proxy sent something behind its answer.
    ProxySpokeFirst,
    Socks(SocksError),
    /// Nobody accepts connections there.
    Refused,
    Unreachable,
    TimedOut,
    Certificate(CertificateProblem),
    /// The encrypted connection failed for another reason.
    Tls,
    /// The answer is not HTTP.
    BadAnswer,
    HeadTooLarge,
    /// The body, or what it unpacks to, is larger than the request allows.
    TooLarge,
    /// The connection ended in the middle.
    Interrupted,
    /// The body cannot be unpacked.
    BadEncoding,
    TooManyRedirects,
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ErrorKind::AddressNotAllowed(what) => return write!(f, "address {what} is not allowed"),
            ErrorKind::PortNotAllowed(port) => return write!(f, "port {port} is not allowed"),
            ErrorKind::TunnelRefused { port, status } => {
                return write!(
                    f,
                    "the proxy refused a tunnel, which this request needs (port {port}, HTTP {status})"
                );
            }
            ErrorKind::Proxy(problem) => return problem.fmt(f),
            ErrorKind::Socks(problem) => return problem.fmt(f),
            ErrorKind::Certificate(problem) => return problem.fmt(f),
            ErrorKind::BadUrl => "not an http address",
            ErrorKind::BadHeader => "a header that cannot be sent",
            ErrorKind::NotResolved => "no such host",
            ErrorKind::NoAddress => "no address",
            ErrorKind::BadProxy => "the proxy address cannot be used",
            ErrorKind::ProxyUnreachable => "the proxy cannot be reached",
            ErrorKind::ProxySpokeFirst => "the proxy sent data before the tunnel was used",
            ErrorKind::Refused => "connection refused",
            ErrorKind::Unreachable => "the server cannot be reached",
            ErrorKind::TimedOut => "timed out",
            ErrorKind::Tls => "the encrypted connection failed",
            ErrorKind::BadAnswer => "the server's answer is not HTTP",
            ErrorKind::HeadTooLarge => "the headers of the answer are too large",
            ErrorKind::TooLarge => "the answer is too large",
            ErrorKind::Interrupted => "the connection was closed too early",
            ErrorKind::BadEncoding => "the answer cannot be unpacked",
            ErrorKind::TooManyRedirects => "too many redirects",
        })
    }
}

/// What went wrong between dcd and a SOCKS5 proxy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SocksError {
    Version,
    Method,
    LoginVersion,
    LoginFailed,
    LoginNeeded,
    /// The proxy cannot be reached, closed the connection or answered nonsense.
    Failed,
    /// The proxy could not connect to the target.
    Reply(u8),
    TimedOut,
    /// A name or a password of more than 255 bytes, which the protocol cannot
    /// carry.
    TooLong,
}

impl fmt::Display for SocksError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SocksError::Version => "socks5: unsupported version",
            SocksError::Method => "socks5: unsupported auth method",
            SocksError::LoginVersion => "socks5: unsupported auth version",
            SocksError::LoginFailed => "socks5: authentication failed",
            SocksError::LoginNeeded => "socks5: username required",
            SocksError::Failed => "socks5: server connection failed",
            SocksError::Reply(n) => {
                return write!(f, "socks5: server connection failed (reply {n})");
            }
            SocksError::TimedOut => "socks5: connection timeout",
            SocksError::TooLong => "socks5: name or password too long",
        })
    }
}

/// Why a server's certificate is not accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CertificateProblem {
    /// Its authority is not trusted, or a certificate in between is missing.
    UnknownIssuer,
    Expired,
    NotYetValid,
    /// It is for another host.
    OtherName,
    /// Its key or signature is of a kind that cannot be verified here, or the
    /// server found nothing both sides can use and broke off before it showed
    /// one.
    Unsupported,
    Other,
}

impl fmt::Display for CertificateProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            CertificateProblem::UnknownIssuer => {
                "the certificate comes from an unknown authority, or the chain is incomplete"
            }
            CertificateProblem::Expired => "the certificate has expired",
            CertificateProblem::NotYetValid => "the certificate is not valid yet",
            CertificateProblem::OtherName => "the certificate is for another host",
            CertificateProblem::Unsupported => {
                "the server's certificate or encryption is of a kind that is not supported, such as ECDSA P-521 or RSA with less than 2048 bits"
            }
            CertificateProblem::Other => "the certificate cannot be verified",
        })
    }
}

/// What a failed connection attempt means.
pub(crate) fn connect_error(e: &io::Error) -> ErrorKind {
    match e.kind() {
        io::ErrorKind::ConnectionRefused => ErrorKind::Refused,
        io::ErrorKind::TimedOut => ErrorKind::TimedOut,
        _ => ErrorKind::Unreachable,
    }
}

/// What a failed TLS handshake means.
pub(crate) fn tls_error(e: &io::Error) -> ErrorKind {
    use rustls::{AlertDescription, CertificateError as C};
    let inner = e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>());
    ErrorKind::Certificate(match inner {
        Some(rustls::Error::InvalidCertificate(problem)) => match problem {
            C::Expired | C::ExpiredContext { .. } => CertificateProblem::Expired,
            C::NotValidYet | C::NotValidYetContext { .. } => CertificateProblem::NotYetValid,
            C::NotValidForName | C::NotValidForNameContext { .. } => CertificateProblem::OtherName,
            C::UnknownIssuer => CertificateProblem::UnknownIssuer,
            C::UnsupportedSignatureAlgorithmContext { .. }
            | C::UnsupportedSignatureAlgorithmForPublicKeyContext { .. } => {
                CertificateProblem::Unsupported
            }
            _ => CertificateProblem::Other,
        },
        Some(rustls::Error::AlertReceived(AlertDescription::HandshakeFailure)) => {
            CertificateProblem::Unsupported
        }
        None if e.kind() == io::ErrorKind::UnexpectedEof => return ErrorKind::Interrupted,
        None if e.kind() == io::ErrorKind::ConnectionReset => return ErrorKind::Interrupted,
        _ => return ErrorKind::Tls,
    })
}
