//! What a failed request or download means: the code that is stored with the
//! task, the words the user sees, and what is worth trying next.
//!
//! The words are those of the 1.x versions. They are the keys of translations,
//! and some decide in the task core whether a task is tried again later.

use std::borrow::Cow;
use std::io;
use std::path::Path;

use dcd_compat::text::lower;
use dcd_compat::url::Url;
use dcd_engine::code;

use crate::hosts::spelled;
use crate::wire::{CertificateReason, HostKey, MissingIssuer, Outcome, Refused};

/// What to do after a failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Then {
    /// It is final.
    Stop,
    /// Another connection may work.
    Reconnect,
    /// The file on the server is not the one that was begun, or cannot be
    /// continued: from the first byte again.
    StartOver { without_ranges: bool },
    /// Nothing, until dc-dl is there again: this is not about the download.
    Wait,
}

#[derive(Clone, Debug)]
pub(crate) struct Failure {
    /// See [`dcd_engine::code`].
    pub code: &'static str,
    pub message: String,
    pub then: Then,
    /// It may only mean that this server allows no more connections, as long as
    /// others are working.
    pub crowded: bool,
    /// What another request may put right.
    pub remedy: Option<Box<Remedy>>,
}

#[derive(Clone, Debug)]
pub(crate) enum Remedy {
    /// The certificate whose issuer the server did not send.
    Issuer(MissingIssuer),
    /// A key of a server that is not one of those that were sent.
    Key(HostKey),
    /// Server and dc-dl have found nothing in common, which can be the type of
    /// the host key.
    NoHandshake,
    /// An HTTP proxy did not open a tunnel.
    NoTunnel,
}

impl Failure {
    pub fn new(code: &'static str, message: impl Into<String>) -> Failure {
        Failure {
            code,
            message: message.into(),
            then: Then::Stop,
            crowded: false,
            remedy: None,
        }
    }

    /// Worth another connection.
    pub fn passing(code: &'static str, message: impl Into<String>) -> Failure {
        Failure {
            then: Then::Reconnect,
            ..Failure::new(code, message)
        }
    }

    pub fn start_over(code: &'static str, message: &str, without_ranges: bool) -> Failure {
        Failure {
            then: Then::StartOver { without_ranges },
            ..Failure::new(code, message)
        }
    }

    /// dc-dl is not running.
    pub fn away(message: String) -> Failure {
        Failure {
            then: Then::Wait,
            ..Failure::new(code::NETWORK, message)
        }
    }

    /// A panic: whatever a server or a file in the folder holds, only the task
    /// ends.
    pub fn internal() -> Failure {
        Failure::new(
            code::UNKNOWN,
            "The download stopped because of an internal error",
        )
    }

    pub fn changed_key() -> Failure {
        Failure::new(code::HOST_KEY, "the server's host key changed")
    }

    pub fn status(status: u16) -> Failure {
        let message = format!("status={status}");
        match status {
            404 | 410 => Failure::new(code::NOT_FOUND, message),
            401 | 403 => Failure {
                crowded: true,
                ..Failure::new(code::LOGIN, message)
            },
            429 | 503 | 509 => Failure {
                crowded: true,
                ..Failure::passing(code::SERVER_BUSY, message)
            },
            500 | 502 | 504 => Failure::passing(code::BAD_RESPONSE, message),
            _ => Failure::new(code::BAD_RESPONSE, message),
        }
    }

    /// Something about a file did not work. `what` is the operation and the
    /// path, where the 1.x versions named them.
    pub fn file(code: &'static str, what: Option<(&str, &Path)>, error: &io::Error) -> Failure {
        const NO_SPACE: i32 = 28;
        const OVER_QUOTA: i32 = 122;
        let words = error_words(error);
        let message = match what {
            Some((operation, path)) => format!("{operation} {}: {words}", path.display()),
            None => words.into_owned(),
        };
        let full = matches!(error.raw_os_error(), Some(NO_SPACE | OVER_QUOTA));
        Failure::new(if full { code::DISK_FULL } else { code }, message)
    }

    /// The same for what safefs says.
    pub fn safefs(code: &'static str, error: &dcd_safefs::Error) -> Failure {
        match error {
            dcd_safefs::Error::Io(e) => Failure::file(code, None, e),
            e => Failure::new(code, e.to_string()),
        }
    }

    /// The end of a transfer that did not succeed. `server` is the address the
    /// request went to. What failed in the file is for whoever has it to say.
    pub fn transfer(outcome: &Outcome, server: &str) -> Failure {
        match outcome {
            Outcome::Blocked => Failure::new(code::UNKNOWN, "address is not allowed"),
            Outcome::HostKey(shown) => Failure {
                remedy: (!shown.known).then(|| Box::new(Remedy::Key(shown.clone()))),
                ..Failure::changed_key()
            },
            Outcome::Certificate(refused) => Failure {
                remedy: refused.issuer.clone().map(|i| Box::new(Remedy::Issuer(i))),
                ..certificate(server, refused)
            },
            Outcome::Curl(error) => Failure {
                remedy: match error.code {
                    _ if error.connect_status >= 300 => Some(Box::new(Remedy::NoTunnel)),
                    NOT_BEGUN => Some(Box::new(Remedy::NoHandshake)),
                    _ => None,
                },
                ..curl(error.code, &error.text, server)
            },
            Outcome::Write(number) => {
                let error = io::Error::from_raw_os_error(*number);
                Failure::file(code::FILE_IO, None, &error)
            }
            // None of them comes without having been asked for
            Outcome::Done | Outcome::Cancelled | Outcome::Field(_) => Failure::internal(),
        }
    }
}

/// libcurl's number for an SSH session that was not established.
const NOT_BEGUN: u16 = 2;
/// libcurl's number for a certificate, or for a host key of a kind it does not
/// know.
const CERTIFICATE: u16 = 60;

/// The meaning of a CURLcode.
fn curl(code: u16, message: &str, server: &str) -> Failure {
    let message = if message.is_empty() {
        format!("curl error {code}")
    } else {
        message.to_owned()
    };
    match code {
        6 => Failure::passing(code::RESOLVE, message),
        5 | 97 => Failure::passing(code::NETWORK, format!("Proxy: {message}")),
        7 => Failure::passing(
            code::NETWORK,
            format!("Failed to establish connection: {message}"),
        ),
        28 => Failure::passing(code::TIMEOUT, message),
        9 | 67 => Failure::new(code::LOGIN, message),
        19 | 78 => Failure::new(code::NOT_FOUND, message),
        33 | 36 => Failure::start_over(code::NO_RESUME, &message, true),
        18 | 55 | 56 | 92 => Failure::passing(code::NETWORK, message),
        47 => Failure::new(code::REDIRECTS, message),
        8 | 13 | 14 | 17 | 30 | 31 => Failure::new(code::FTP_COMMAND, message),
        1 => Failure::new(code::UNKNOWN, "unsupported protocol"),
        CERTIFICATE => {
            let refused = Refused {
                why: CertificateReason::Other,
                text: message,
                issuer: None,
            };
            certificate(server, &refused)
        }
        _ => Failure::new(code::UNKNOWN, message),
    }
}

/// Explains why a server's certificate was not accepted, and names the server,
/// which after a redirect is not the host of the link. The usual causes need
/// different remedies: a server that leaves out certificates, a private
/// authority or a proxy that intercepts, the clock of the NAS, a certificate
/// for another name.
fn certificate(server: &str, refused: &Refused) -> Failure {
    let parsed = Url::parse(server).ok();
    let host = parsed
        .as_ref()
        .map(Url::hostname)
        .filter(|h| !h.is_empty())
        .unwrap_or(Cow::Borrowed(server));
    let host = match host.split_once('%') {
        Some((address, zone)) => format!("{}%{zone}", spelled(address)),
        None => spelled(&host),
    };
    let text = match refused.why {
        CertificateReason::OtherHost => {
            format!("The certificate of {host} was issued for another host name")
        }
        CertificateReason::Incomplete => format!(
            "The certificate of {host} cannot be verified: the server does not send its complete certificate chain, or its certificate authority is not trusted"
        ),
        CertificateReason::SelfSigned => format!(
            "The certificate of {host} cannot be verified: it is self-signed or issued by a certificate authority the NAS does not trust"
        ),
        CertificateReason::Expired => format!(
            "The certificate of {host} has expired or is not valid yet; check the NAS's date and time"
        ),
        CertificateReason::Other => {
            format!(
                "The certificate of {host} cannot be verified ({})",
                bare_reason(&refused.text)
            )
        }
    };
    Failure::new(code::UNKNOWN, text)
}

/// Without what libcurl puts around it, which depends on where the check was
/// made: in the handshake or after it.
fn bare_reason(message: &str) -> &str {
    let mut reason = message;
    for prefix in [
        "SSL certificate problem: ",
        "SSL certificate OpenSSL verify result: ",
    ] {
        reason = reason.strip_prefix(prefix).unwrap_or(reason);
    }
    // OpenSSL's number, ` (23)`
    let number = reason
        .strip_suffix(')')
        .and_then(|r| r.rsplit_once(" ("))
        .filter(|(_, n)| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()));
    match number.map_or(reason, |(before, _)| before) {
        "" => "curl error 60",
        reason => reason,
    }
}

/// The words of the 1.x versions for an error of the system. Those of the C
/// library are other ones, and Rust adds a number.
pub(crate) fn error_words(error: &io::Error) -> Cow<'static, str> {
    let known = match error.raw_os_error() {
        Some(1) => "operation not permitted",
        Some(2) => "no such file or directory",
        Some(5) => "input/output error",
        Some(12) => "cannot allocate memory",
        Some(13) => "permission denied",
        Some(17) => "file exists",
        Some(19) => "no such device",
        Some(20) => "not a directory",
        Some(21) => "is a directory",
        Some(22) => "invalid argument",
        Some(23) => "too many open files in system",
        Some(24) => "too many open files",
        Some(27) => "file too large",
        Some(28) => "no space left on device",
        Some(30) => "read-only file system",
        Some(32) => "broken pipe",
        Some(36) => "file name too long",
        Some(104) => "connection reset by peer",
        Some(111) => "connection refused",
        Some(122) => "disk quota exceeded",
        _ => {
            let text = error.to_string();
            let text = text.split(" (os error").next().unwrap_or_default();
            return Cow::Owned(lower(text));
        }
    };
    Cow::Borrowed(known)
}
