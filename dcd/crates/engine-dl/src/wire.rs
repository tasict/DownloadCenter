//! The messages between dcd and dc-dl, the program that does the transfers with
//! libcurl: what they are made of, and what a value may be. `dcdl/PROTOCOL.md`
//! describes them.
//!
//! A message is an object with one member, named after its kind. Every field is
//! there whatever its value is, and there are no others, so that nothing can be
//! left out without a word: not a guard, not the addresses that were checked.
//! dc-dl reads what comes from the internet, so its words are believed no more
//! than those of a server.
//!
//! How they are cut on the link is the business of `dcd_sidecar`, and what may
//! come when that of [`session`](crate::session).

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use dcd_sidecar::Unfit;
use serde::{Deserialize, Deserializer, Serialize};

pub(crate) const PROTOCOL: u64 = 2;
/// The longest message.
pub(crate) const LARGEST: usize = 1 << 20;
/// What dc-dl takes at once.
pub(crate) const MOST_TRANSFERS: usize = 256;
const MOST_HEADERS: usize = 1000;
const MOST_KEYS: usize = 1000;
/// Certificates that may complete a chain, and the length of one in base64.
const CHAIN: (usize, usize) = (8, (16_usize << 10).div_ceil(3) * 4);
const MOST_ADDRESSES: usize = 256;

const LARGEST_NUMBER: u64 = (1 << 53) - 1;

// --- what dcd says -----------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Say<'a> {
    Hello {
        protocol: u64,
        /// The memory all transfers may have together, in bytes.
        buffers: u64,
        prefer_chacha: bool,
    },
    Start {
        id: u64,
        task: u64,
        rate: u64,
        #[serde(flatten)]
        ask: &'a Ask,
    },
    Write {
        id: u64,
        from: u64,
        to: u64,
    },
    Shorten {
        id: u64,
        to: u64,
    },
    Rate {
        task: u64,
        rate: u64,
    },
    Cancel {
        id: u64,
    },
    Ping {
        number: u64,
    },
}

/// A request. It holds passwords, so it is never printed.
#[derive(Clone, Serialize)]
pub(crate) struct Ask {
    pub url: String,
    /// Only what the server says about the file.
    pub head: bool,
    pub range: Option<Span>,
    pub headers: Vec<String>,
    pub ua: &'static str,
    pub login: Option<Login>,
    pub proxy: Option<String>,
    pub connect: Connect,
    pub guard: bool,
    /// Certificates that may complete a chain, in base64.
    pub chain: Vec<String>,
    pub skip_cert_check: bool,
    /// The keys the server of SFTP and SCP may show, `<type> <base64>`.
    pub host_keys: Vec<String>,
}

/// The bytes from `from` to before `to`, or to the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Span {
    pub from: u64,
    pub to: Option<u64>,
}

#[derive(Clone, Serialize)]
pub(crate) struct Login {
    pub user: String,
    pub password: String,
}

/// Where the connection may go, as far as that was checked.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Connect {
    /// Nothing was checked: libcurl looks the name up, or the proxy does.
    #[default]
    Any,
    /// The addresses the host of `url` stands for. dc-dl connects to one of
    /// them, or hands one to a SOCKS5 proxy, and asks no resolver; name, `Host`
    /// and certificate stay those of `url`.
    Addresses(Vec<String>),
    /// `address:port`. The HTTP proxy is asked for a tunnel to it, for http too;
    /// again the rest stays that of `url`.
    Tunnel(String),
}

impl Ask {
    pub fn new(url: impl Into<String>) -> Ask {
        Ask {
            url: url.into(),
            head: false,
            range: None,
            headers: Vec::new(),
            ua: "DownloadCenter/1.0",
            login: None,
            proxy: None,
            connect: Connect::Any,
            guard: false,
            chain: Vec::new(),
            skip_cert_check: false,
            host_keys: Vec::new(),
        }
    }

    /// The first field dc-dl would refuse, for all that need not be asked. What
    /// is wrong with an address in the eyes of libcurl only dc-dl knows.
    pub fn wrong(&self) -> Option<&'static str> {
        let odd = |text: &str| text.contains('\0');
        let lines = |text: &String| text.contains(['\0', '\r', '\n']);
        let login = |login: &Login| odd(&login.user) || odd(&login.password);
        let addresses = match &self.connect {
            Connect::Addresses(list) => (1..=MOST_ADDRESSES).contains(&list.len()),
            _ => true,
        };
        let fields = [
            ("url", !odd(&self.url)),
            (
                "headers",
                self.headers.len() <= MOST_HEADERS && !self.headers.iter().any(lines),
            ),
            ("login", !self.login.as_ref().is_some_and(login)),
            ("proxy", !self.proxy.as_deref().is_some_and(odd)),
            ("connect", addresses),
            (
                "chain",
                self.chain.len() <= CHAIN.0 && self.chain.iter().all(|one| one.len() <= CHAIN.1),
            ),
            ("host_keys", self.host_keys.len() <= MOST_KEYS),
        ];
        fields.iter().find(|(_, good)| !good).map(|(name, _)| *name)
    }
}

// --- what dc-dl says ---------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Said {
    Head(Head),
    Shortened {
        id: u64,
        to: u64,
    },
    /// Transfer, received, written.
    Progress(Vec<(u64, u64, u64)>),
    End(End),
    Pong {
        number: u64,
    },
}

/// What dc-dl says about itself.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct About {
    protocol: u64,
    pub version: String,
    pub curl: String,
    ssl: String,
    libssh: String,
    nghttp2: String,
    http2: bool,
    aes_hw: bool,
    /// The schemes it takes.
    pub protocols: Vec<String>,
}

/// What is known about the answer before the data.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Head {
    pub id: u64,
    /// 0 when there is none.
    pub status: u16,
    /// The lines as they came, the status first.
    pub headers: Vec<String>,
    /// The bytes to come.
    #[serde(deserialize_with = "or_null")]
    pub length: Option<u64>,
    /// Seconds since 1970.
    #[serde(deserialize_with = "or_null")]
    pub time: Option<u64>,
}

impl Head {
    /// The value of a header, empty when it is not there.
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .iter()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.trim().eq_ignore_ascii_case(name))
            .map_or("", |(_, value)| value.trim())
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct End {
    pub id: u64,
    pub received: u64,
    pub written: u64,
    pub result: Outcome,
}

/// How a transfer ended.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    /// The range is written, or the server said that there is no more.
    Done,
    Cancelled,
    /// The guard refused the address, or it is none of those that were named.
    Blocked,
    /// This field of the request cannot be meant.
    Field(String),
    /// Writing failed: the number of the error.
    Write(i32),
    HostKey(HostKey),
    Certificate(Refused),
    Curl(CurlError),
}

/// The key a server of SFTP or SCP showed, which is none of those that were
/// sent.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HostKey {
    /// There is one of this type, and it is another one.
    pub known: bool,
    /// The host as libcurl spells it.
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// In base64.
    pub key: String,
}

/// A certificate that was not accepted.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Refused {
    pub why: CertificateReason,
    pub text: String,
    #[serde(deserialize_with = "or_null")]
    pub issuer: Option<MissingIssuer>,
}

/// A certificate whose issuer the server did not send.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MissingIssuer {
    /// In base64.
    pub cert: String,
    /// Where it says that its issuer can be fetched.
    pub urls: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CertificateReason {
    /// A certificate in between is missing, or the authority is not trusted.
    Incomplete,
    SelfSigned,
    /// Or not valid yet.
    Expired,
    OtherHost,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CurlError {
    /// A CURLcode.
    pub code: u16,
    pub text: String,
    /// The status of the HTTP proxy's answer to `CONNECT`, 0 without one.
    pub connect_status: u16,
}

/// An `Option` that has to be named: serde would take one that is missing for
/// `null`.
fn or_null<'de, D: Deserializer<'de>, T: Deserialize<'de>>(from: D) -> Result<Option<T>, D::Error> {
    Option::deserialize(from)
}

/// Reads the answer to `hello`. The protocol is judged before all the rest,
/// which may look otherwise in another one.
pub(crate) fn read_hello(message: &[u8]) -> Result<About, Unfit> {
    #[derive(Deserialize)]
    struct Any {
        hello: Protocol,
    }
    #[derive(Deserialize)]
    struct Protocol {
        protocol: u64,
        #[serde(default)]
        version: String,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Hello {
        hello: About,
    }

    let no_answer = |e: serde_json::Error| Unfit::Answer(format!("its first message: {e}"));
    let any: Any = serde_json::from_slice(message).map_err(no_answer)?;
    if any.hello.protocol != PROTOCOL {
        let short = any.hello.version.chars().take(32).collect::<String>();
        return Err(Unfit::Version(short));
    }
    let Hello { hello: about } = serde_json::from_slice(message).map_err(no_answer)?;
    let libraries = [&about.curl, &about.ssl, &about.libssh, &about.nghttp2];
    let good = about.version.len() <= 32
        && libraries.iter().all(|text| text.len() <= 64)
        && about.protocols.len() <= 32
        && about.protocols.iter().all(|scheme| scheme.len() <= 16);
    if !good {
        return Err(Unfit::Answer("its first message is too long".to_owned()));
    }
    Ok(about)
}

/// Reads any other message. The error is for the log, and has nothing in it that
/// a server said.
pub(crate) fn read(message: &[u8]) -> Result<Said, String> {
    let said: Said = serde_json::from_slice(message).map_err(|e| {
        let kind = match e.classify() {
            serde_json::error::Category::Data => "a message that is not as it should be",
            _ => "a message that cannot be read",
        };
        kind.to_owned()
    })?;
    match said.excess() {
        None => Ok(said),
        Some(what) => Err(format!("{what} out of all bounds")),
    }
}

impl Said {
    /// What is longer or larger than there is any need for.
    fn excess(&self) -> Option<&'static str> {
        let is = |bad: bool, what| bad.then_some(what);
        match self {
            Said::Head(head) => {
                let bytes: usize = head.headers.iter().map(String::len).sum();
                let long = head.headers.iter().any(|line| line.len() > 4096);
                is(head.status > 999, "a status")
                    .or_else(|| {
                        let bad = long || head.headers.len() > 200 || bytes > 64 << 10;
                        is(bad, "headers")
                    })
                    .or_else(|| {
                        let numbers = [head.length, head.time].into_iter().flatten();
                        is(numbers.max() > Some(LARGEST_NUMBER), "a number")
                    })
            }
            Said::End(end) => end.result.excess(),
            Said::Progress(list) => is(list.len() > MOST_TRANSFERS, "progress"),
            Said::Shortened { .. } | Said::Pong { .. } => None,
        }
    }
}

impl Outcome {
    fn excess(&self) -> Option<&'static str> {
        const TEXT: usize = 512;
        let is = |bad: bool, what| bad.then_some(what);
        match self {
            Outcome::Done | Outcome::Cancelled | Outcome::Blocked => None,
            Outcome::Field(name) => is(name.len() > 32, "the name of a field"),
            Outcome::Write(number) => is(!(1..=4095).contains(number), "an error"),
            Outcome::HostKey(key) => is(key.name.len() > 1024 || !key.is_sound(), "a host key"),
            Outcome::Certificate(refused) => {
                is(refused.text.len() > TEXT, "a text").or_else(|| {
                    let bad = refused.issuer.as_ref().is_some_and(|issuer| {
                        issuer.cert.len() > CHAIN.1
                            || issuer.urls.len() > 4
                            || issuer.urls.iter().any(|url| url.len() > 1024)
                    });
                    is(bad, "a certificate")
                })
            }
            Outcome::Curl(error) => {
                let good = (1..=999).contains(&error.code) && error.connect_status <= 999;
                is(!good || error.text.len() > TEXT, "an error")
            }
        }
    }
}

impl HostKey {
    /// It is written into a file that is read line by line, so it must be what
    /// it says: the key itself begins with the name of its type.
    fn is_sound(&self) -> bool {
        const LONGEST: usize = 12 << 10;
        let word = |c: u8| c.is_ascii_alphanumeric() || b"@.-_".contains(&c);
        let kind = self.kind.as_bytes();
        if !(1..=32).contains(&kind.len())
            || !kind.iter().all(|c| word(*c))
            || self.key.len() > LONGEST
        {
            return false;
        }
        let key = STANDARD.decode(&self.key).unwrap_or_default();
        let named = key.split_first_chunk().is_some_and(|(length, rest)| {
            u32::from_be_bytes(*length) as usize == kind.len() && rest.starts_with(kind)
        });
        named && key.len() > 4 + kind.len()
    }

    /// As it is sent, and as it is written down.
    pub fn line(&self) -> String {
        format!("{} {}", self.kind, self.key)
    }
}
