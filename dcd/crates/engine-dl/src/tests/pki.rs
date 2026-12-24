//! Certificates made for a test: authorities that sign for each other, and
//! servers that leave something out.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ring::digest::{SHA256, digest};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

use crate::wire::MissingIssuer;

/// Just enough DER for a certificate.
fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let length = u16::try_from(content.len()).unwrap().to_be_bytes();
    let mut out = vec![tag];
    match length {
        [0, n @ 0..=127] => out.push(n),
        [0, n] => out.extend([0x81, n]),
        _ => out.extend([0x82, length[0], length[1]]),
    }
    out.extend(content);
    out
}

fn seq(parts: &[&[u8]]) -> Vec<u8> {
    tlv(0x30, &parts.concat())
}

const ECDSA_SHA256: &[u8] = &[0x06, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 2];
const EC_KEY: &[u8] = &[0x06, 7, 0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1];
const P256: &[u8] = &[0x06, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7];
/// Authority information access, and the issuers in it.
const ACCESS: &[u8] = &[0x06, 8, 0x2b, 6, 1, 5, 5, 7, 1, 1];
const ISSUERS: &[u8] = &[0x06, 8, 0x2b, 6, 1, 5, 5, 7, 0x30, 2];
const SIGNED_DATA: &[u8] = &[0x06, 9, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 2];
const DATA: &[u8] = &[0x06, 9, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 1];

/// From and until.
pub type Validity = (&'static str, &'static str);
pub const VALID: Validity = ("20200101000000Z", "20990101000000Z");
pub const EXPIRED: Validity = ("20200101000000Z", "20210101000000Z");

/// A certificate with its key.
pub struct Node {
    name: String,
    key: EcdsaKeyPair,
    pkcs8: Vec<u8>,
    pub der: Vec<u8>,
}

impl Node {
    /// An authority. `issuer` is where the certificate of its parent can be
    /// had; empty for nowhere.
    pub fn authority(name: &str, parent: Option<&Node>, issuer: &str) -> Node {
        let basic = seq(&[
            &[0x06, 3, 0x55, 0x1d, 19, 1, 1, 0xff],
            &tlv(0x04, &seq(&[&[1, 1, 0xff]])),
        ]);
        Node::new(name, parent, issuer, VALID, &basic, None)
    }

    /// The certificate of a server on 127.0.0.1, or under another name.
    pub fn server(parent: &Node, issuer: &str, name: Option<&str>, valid: Validity) -> Node {
        let name = match name {
            None => tlv(0x87, &[127, 0, 0, 1]),
            Some(name) => tlv(0x82, name.as_bytes()),
        };
        let names = seq(&[&[0x06, 3, 0x55, 0x1d, 17], &tlv(0x04, &seq(&[&name]))]);
        Node::new("server", Some(parent), issuer, valid, &names, None)
    }

    /// The certificate of a server that names another issuer than the one that
    /// signed it.
    pub fn misleading(parent: &Node, issuer: &str, named: &Node) -> Node {
        Node::new("server", Some(parent), issuer, VALID, &[], Some(named))
    }

    fn new(
        name: &str,
        parent: Option<&Node>,
        issuer: &str,
        valid: Validity,
        more: &[u8],
        named: Option<&Node>,
    ) -> Node {
        static SERIAL: AtomicU32 = AtomicU32::new(0x1000_0000);
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed).to_be_bytes();
        let (algorithm, random) = (&ECDSA_P256_SHA256_ASN1_SIGNING, SystemRandom::new());
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(algorithm, &random).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(algorithm, pkcs8.as_ref(), &random).unwrap();
        let (signer, issuer_name) = parent.map_or((&key, name), |p| (&p.key, &p.name));
        let common = |name: &str| {
            let attribute = seq(&[&[0x06, 3, 0x55, 4, 3], &tlv(0x0c, name.as_bytes())]);
            seq(&[&tlv(0x31, &attribute)])
        };
        let id =
            |key: &EcdsaKeyPair| digest(&SHA256, key.public_key().as_ref()).as_ref()[..20].to_vec();
        let own_id = tlv(0x04, &tlv(0x04, &id(&key)));
        let issuer_id = id(named.map_or(signer, |n| &n.key));
        let issuer_id = tlv(0x04, &seq(&[&tlv(0x80, &issuer_id)]));
        let mut extensions = [
            more,
            &seq(&[&[0x06, 3, 0x55, 0x1d, 14], &own_id]),
            &seq(&[&[0x06, 3, 0x55, 0x1d, 35], &issuer_id]),
        ]
        .concat();
        if !issuer.is_empty() {
            let access = seq(&[&seq(&[ISSUERS, &tlv(0x86, issuer.as_bytes())])]);
            extensions.extend(seq(&[ACCESS, &tlv(0x04, &access)]));
        }
        let public = [&[0], key.public_key().as_ref()].concat();
        let body = seq(&[
            &[0xa0, 3, 2, 1, 2],
            &tlv(0x02, &serial),
            &seq(&[ECDSA_SHA256]),
            &common(issuer_name),
            &seq(&[
                &tlv(0x18, valid.0.as_bytes()),
                &tlv(0x18, valid.1.as_bytes()),
            ]),
            &common(name),
            &seq(&[&seq(&[EC_KEY, P256]), &tlv(0x03, &public)]),
            &tlv(0xa3, &seq(&[&extensions])),
        ]);
        let signature = signer.sign(&random, &body).unwrap();
        let signature = [&[0], signature.as_ref()].concat();
        Node {
            name: name.to_owned(),
            der: seq(&[&body, &seq(&[ECDSA_SHA256]), &tlv(0x03, &signature)]),
            pkcs8: pkcs8.as_ref().to_vec(),
            key,
        }
    }

    pub fn pem(&self) -> String {
        let text = STANDARD.encode(&self.der);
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

    /// A server that shows this certificate and no other.
    pub fn alone(&self) -> Arc<ServerConfig> {
        #[expect(deprecated, reason = "the provider of the rest of the daemon")]
        let provider = rustls::crypto::ring::default_provider();
        let key = PrivatePkcs8KeyDer::from(self.pkcs8.clone()).into();
        let chain = vec![CertificateDer::from(self.der.clone())];
        let config = ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap();
        Arc::new(config)
    }

    /// What dc-dl reports when the issuer of this one is missing.
    pub fn missing(&self, url: &str) -> MissingIssuer {
        MissingIssuer {
            cert: STANDARD.encode(&self.der),
            urls: vec![url.to_owned()],
        }
    }
}

/// Certificates in the form of a `.p7c` file.
pub fn pkcs7(certificates: &[&Node]) -> Vec<u8> {
    let all: Vec<u8> = certificates.iter().flat_map(|n| n.der.clone()).collect();
    let signed = seq(&[
        &[2, 1, 1],
        &tlv(0x31, &[]),
        &seq(&[DATA]),
        &tlv(0xa0, &all),
        &tlv(0x31, &[]),
    ]);
    seq(&[SIGNED_DATA, &tlv(0xa0, &signed)])
}
