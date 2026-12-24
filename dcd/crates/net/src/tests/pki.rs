//! Certificates made for a test, and servers that show them. The keys are made
//! when the test runs.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use base64::Engine;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::{ServerConfig, SupportedProtocolVersion};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use super::world::HELLO;
use crate::Roots;

/// Just enough DER for a certificate.
pub fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let len = u16::try_from(content.len()).unwrap().to_be_bytes();
    let mut out = vec![tag];
    match len {
        [0, n @ 0..=127] => out.push(n),
        [0, n] => out.extend([0x81, n]),
        _ => out.extend([0x82, len[0], len[1]]),
    }
    out.extend(content);
    out
}

pub fn seq(parts: &[&[u8]]) -> Vec<u8> {
    tlv(0x30, &parts.concat())
}

pub const ECDSA_SHA256: &[u8] = &[0x06, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 2];
pub const ECDSA_SHA512: &[u8] = &[0x06, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 4];
pub const RSA_SHA256: &[u8] = &[
    0x06, 9, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 11, 0x05, 0,
];
const EC_KEY: &[u8] = &[0x06, 7, 0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1];
const P256: &[u8] = &[0x06, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7];
const P521: &[u8] = &[0x06, 5, 0x2b, 0x81, 4, 0, 0x23];
const RSA: &[u8] = &[
    0x06, 9, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1, 0x05, 0,
];

fn public_key(algorithm: &[&[u8]], key: &[u8]) -> Vec<u8> {
    seq(&[&seq(algorithm), &tlv(0x03, &[&[0], key].concat())])
}

/// A P-521 key as it stands in a certificate. Nobody has the private one.
pub fn p521_key() -> Vec<u8> {
    public_key(&[EC_KEY, P521], &[&[4][..], &[0x5a; 132]].concat())
}

/// The same for an RSA key of this many bits.
pub fn rsa_key(bits: usize) -> Vec<u8> {
    let modulus = tlv(0x02, &[&[0][..], &vec![0xc5; bits / 8]].concat());
    public_key(&[RSA], &seq(&[&modulus, &[0x02, 3, 1, 0, 1]]))
}

fn name(common: &str) -> Vec<u8> {
    let attribute = seq(&[&[0x06, 3, 0x55, 4, 3], &tlv(0x0c, common.as_bytes())]);
    seq(&[&tlv(0x31, &attribute)])
}

pub fn extension(id: u8, critical: bool, value: &[u8]) -> Vec<u8> {
    let critical: &[u8] = if critical { &[1, 1, 0xff] } else { &[] };
    seq(&[&[0x06, 3, 0x55, 0x1d, id], critical, &tlv(0x04, value)])
}

pub struct Key(EcdsaKeyPair, Vec<u8>);

impl Key {
    pub fn new() -> Key {
        let (alg, random) = (&ECDSA_P256_SHA256_ASN1_SIGNING, SystemRandom::new());
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(alg, &random)
            .unwrap()
            .as_ref()
            .to_vec();
        Key(
            EcdsaKeyPair::from_pkcs8(alg, &pkcs8, &random).unwrap(),
            pkcs8,
        )
    }
}

/// From and until, as ASN.1 writes them.
pub type Validity = (&'static str, &'static str);
pub const VALID: Validity = ("20200101000000Z", "20990101000000Z");
pub const EXPIRED: Validity = ("20200101000000Z", "20210101000000Z");
pub const LATER: Validity = ("20980101000000Z", "20990101000000Z");

/// What a certificate says.
#[derive(Clone)]
pub struct Says<'a> {
    pub subject: &'a str,
    /// The hosts and addresses it is for.
    pub names: &'a [&'a str],
    pub valid: Validity,
    /// Whether it is for an authority; `None` leaves the question open.
    pub authority: Option<bool>,
    /// More extensions, as they are.
    pub more: Vec<Vec<u8>>,
    /// Another key than the one of the test.
    pub public_key: Option<Vec<u8>>,
    /// What the signature claims to be.
    pub signature: &'a [u8],
}

impl Default for Says<'_> {
    fn default() -> Self {
        Says {
            subject: "server",
            names: &["public.example", "127.0.0.1"],
            valid: VALID,
            authority: None,
            more: Vec::new(),
            public_key: None,
            signature: ECDSA_SHA256,
        }
    }
}

impl Says<'_> {
    /// The certificate, signed by its own key.
    pub fn by_itself(&self, key: &Key) -> Vec<u8> {
        self.by(key, self.subject, key)
    }

    /// The certificate for the owner of `key`, signed with the key of `issuer`.
    pub fn by(&self, key: &Key, issuer: &str, signer: &Key) -> Vec<u8> {
        static SERIAL: AtomicU32 = AtomicU32::new(0x1000_0000);
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed).to_be_bytes();
        let mut extensions = self.more.concat();
        if !self.names.is_empty() {
            let names = self.names.iter().map(|n| match n.parse::<IpAddr>() {
                Ok(IpAddr::V4(ip)) => tlv(0x87, &ip.octets()),
                Ok(IpAddr::V6(ip)) => tlv(0x87, &ip.octets()),
                Err(_) => tlv(0x82, n.as_bytes()),
            });
            let names: Vec<_> = names.collect();
            extensions.extend(extension(17, false, &tlv(0x30, &names.concat())));
        }
        if let Some(authority) = self.authority {
            let yes: &[u8] = if authority { &[1, 1, 0xff] } else { &[] };
            extensions.extend(extension(19, true, &seq(&[yes])));
        }
        let own = || public_key(&[EC_KEY, P256], key.0.public_key().as_ref());
        let body = seq(&[
            &[0xa0, 3, 2, 1, 2],
            &tlv(0x02, &serial),
            &seq(&[self.signature]),
            &name(issuer),
            &seq(&[
                &tlv(0x18, self.valid.0.as_bytes()),
                &tlv(0x18, self.valid.1.as_bytes()),
            ]),
            &name(self.subject),
            &self.public_key.clone().unwrap_or_else(own),
            &tlv(0xa3, &seq(&[&extensions])),
        ]);
        let signature = signer.0.sign(&SystemRandom::new(), &body).unwrap();
        let signature = [&[0], signature.as_ref()].concat();
        seq(&[&body, &seq(&[self.signature]), &tlv(0x03, &signature)])
    }
}

/// A certificate authority.
pub struct Authority {
    name: String,
    key: Key,
    pub der: Vec<u8>,
}

impl Authority {
    pub fn new(common: &str) -> Authority {
        let key = Key::new();
        let says = Says {
            subject: common,
            names: &[],
            authority: Some(true),
            ..Says::default()
        };
        Authority {
            name: common.to_owned(),
            der: says.by_itself(&key),
            key,
        }
    }

    pub fn pem(&self) -> String {
        pem(&self.der)
    }

    pub fn sign(&self, says: &Says<'_>, key: &Key) -> Vec<u8> {
        says.by(key, &self.name, &self.key)
    }

    /// Another certificate for its own key.
    pub fn sign_as_itself(&self, says: &Says<'_>) -> Vec<u8> {
        says.by(&self.key, &self.name, &self.key)
    }

    /// The configuration of a server with a certificate for these names.
    pub fn server(&self, names: &[&str], valid: Validity) -> Arc<ServerConfig> {
        let says = Says {
            names,
            valid,
            ..Says::default()
        };
        let key = Key::new();
        server(vec![self.sign(&says, &key)], &key)
    }
}

pub fn pem(der: &[u8]) -> String {
    let text = base64::engine::general_purpose::STANDARD.encode(der);
    let lines: Vec<_> = text
        .as_bytes()
        .chunks(64)
        .map(|l| str::from_utf8(l).unwrap())
        .collect();
    format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        lines.join("\n")
    )
}

/// Shows its certificates to everybody, whether the key belongs to them or not.
#[derive(Debug)]
struct Shows(Arc<CertifiedKey>);

impl ResolvesServerCert for Shows {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.clone())
    }
}

/// A server that shows these certificates and signs with this key.
pub fn server(chain: Vec<Vec<u8>>, key: &Key) -> Arc<ServerConfig> {
    server_with(chain, key, rustls::ALL_VERSIONS)
}

pub fn server_with(
    chain: Vec<Vec<u8>>,
    key: &Key,
    versions: &[&'static SupportedProtocolVersion],
) -> Arc<ServerConfig> {
    #[expect(deprecated, reason = "as in the client")]
    let provider = rustls::crypto::ring::default_provider();
    let key = PrivatePkcs8KeyDer::from(key.1.clone()).into();
    let key = provider.key_provider.load_private_key(key).unwrap();
    let chain = chain.into_iter().map(CertificateDer::from).collect();
    let config = ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(versions)
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Shows(Arc::new(CertifiedKey::new(chain, key)))));
    Arc::new(config)
}

/// An https server on `at` that answers "hello" to everything.
pub async fn https_server(at: &str, config: Arc<ServerConfig>) -> SocketAddr {
    let listener = TcpListener::bind(at).await.unwrap();
    let at = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = TlsAcceptor::from(config.clone());
            tokio::spawn(async move {
                let mut stream = acceptor.accept(stream).await?;
                let mut last = [0; 4];
                loop {
                    last.rotate_left(1);
                    last[3] = stream.read_u8().await?;
                    if last == *b"\r\n\r\n" {
                        stream.write_all(HELLO.as_bytes()).await?;
                        stream.flush().await?;
                    }
                }
                #[expect(unreachable_code, reason = "gives the block its type")]
                std::io::Result::Ok(())
            });
        }
    });
    at
}

/// A file of this test.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new(content: &str) -> Scratch {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("dcd-net-{}-{n}", std::process::id()));
        std::fs::write(&path, content).unwrap();
        Scratch(path)
    }
}

impl std::ops::Deref for Scratch {
    type Target = PathBuf;
    fn deref(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub fn trusting(authority: &Authority) -> Roots {
    trusting_all(&[&authority.der])
}

/// A CA list with these certificates.
pub fn trusting_all(certificates: &[&[u8]]) -> Roots {
    let list: String = certificates.iter().map(|der| pem(der)).collect();
    Roots::load(&Scratch::new(&format!("# a CA list\n{list}")))
}
