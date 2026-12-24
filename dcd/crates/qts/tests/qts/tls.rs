use std::sync::Arc;

use dcd_qts::{Qts, SessionId};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::{CertifiedKey, SingleCertAndKey};
use tokio_rustls::TlsAcceptor;

use crate::nas::{Nas, Server, Stream, Who, sign_in};

/// One DER value with these contents.
fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let inside = parts.concat();
    let length = inside.len();
    let mut out = match length {
        0..128 => vec![tag, length as u8],
        128..256 => vec![tag, 0x81, length as u8],
        _ => vec![tag, 0x82, (length >> 8) as u8, length as u8],
    };
    out.extend(inside);
    out
}

/// A key and a certificate as old as the first version of the format, for no
/// name, long expired and with a signature that is none: what an appliance may
/// have.
fn old_certificate() -> (Vec<u8>, Vec<u8>) {
    let (random, kind) = (SystemRandom::new(), &ECDSA_P256_SHA256_ASN1_SIGNING);
    let key = EcdsaKeyPair::generate_pkcs8(kind, &random).unwrap();
    let pair = EcdsaKeyPair::from_pkcs8(kind, key.as_ref(), &random).unwrap();
    let ecdsa = b"\x2a\x86\x48\xce\x3d\x04\x03\x02";
    let algorithm = der(0x30, &[&der(6, &[ecdsa])]);
    let curve = [
        der(6, &[b"\x2a\x86\x48\xce\x3d\x02\x01"]),
        der(6, &[b"\x2a\x86\x48\xce\x3d\x03\x01\x07"]),
    ];
    let public = der(3, &[&[0], pair.public_key().as_ref()]);
    let info = der(
        0x30,
        &[
            &der(2, &[&[1]]),
            &algorithm,
            &der(0x30, &[]),
            &der(
                0x30,
                &[
                    &der(0x17, &[b"100101000000Z"]),
                    &der(0x17, &[b"110101000000Z"]),
                ],
            ),
            &der(0x30, &[]),
            &der(0x30, &[&der(0x30, &[&curve.concat()]), &public]),
        ],
    );
    let certificate = der(0x30, &[&info, &algorithm, &der(3, &[&[0], &[7; 64]])]);
    (certificate, key.as_ref().to_vec())
}

fn acceptor() -> TlsAcceptor {
    #[expect(deprecated, reason = "ring lacks post-quantum key exchange")]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let (certificate, key) = old_certificate();
    let key = PrivateKeyDer::Pkcs8(key.into());
    let key = provider.key_provider.load_private_key(key).unwrap();
    let chain = vec![CertificateDer::from(certificate)];
    let identity = SingleCertAndKey::from(CertifiedKey::new(chain, key));
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(identity));
    TlsAcceptor::from(Arc::new(config))
}

#[tokio::test]
async fn the_second_port_is_encrypted_and_checked_too() {
    let acceptor = acceptor();
    let second = Server::wrapped(sign_in, move |stream| {
        let accept = acceptor.accept(stream);
        async { Some(Box::new(accept.await.ok()?) as Box<dyn Stream>) }
    })
    .await;
    let nas = Nas::default();
    nas.setting("Stunnel", "Port", &second.port.to_string());
    let id = SessionId::new("carol-1").unwrap();

    // Nobody listens on the first port
    nas.listens(second.port, Who::Root);
    let qts = Qts::new(nas.place(1));
    let said = qts.check_session(&id, "192.0.2.1", "").await;
    assert_eq!(said.unwrap().unwrap().user, "carol");
    let asked = second.asked().remove(0);
    assert_eq!(asked.headers["host"], format!("127.0.0.1:{}", second.port));

    // Or a program of somebody else
    let first = Server::start(sign_in).await;
    nas.listens(first.port, Who::User(33));
    let qts = Qts::new(nas.place(first.port));
    assert!(qts.check_session(&id, "", "").await.is_ok());
    assert_eq!((first.asked().len(), second.asked().len()), (0, 1));

    // At both
    nas.listens(second.port, Who::User(33));
    let said = qts.check_session(&id, "", "").await.unwrap_err();
    assert_eq!(said.to_string().matches("nothing was sent").count(), 2);
    assert_eq!((first.asked().len(), second.asked().len()), (0, 0));
}
