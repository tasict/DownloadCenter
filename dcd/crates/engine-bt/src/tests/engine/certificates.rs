//! Trackers with certificates: those of the system's authorities and those of
//! the list the package brings along are good, and no others.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use dcd_engine::Connection;
use dcd_net::{Lookup, Net, Roots};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

use super::super::real::dcbt;
use super::super::swarm::Tracker;
use super::super::world::{PIECE, Scratch, random, run_for, torrent_with, within};
use super::{Bt, SOON, data, global, hasty, request, up};
use crate::program::USER;
use crate::{TRACKER_CERTIFICATE, TorrentEngine};

/// Just enough DER for a certificate.
fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let length = u16::try_from(content.len()).unwrap().to_be_bytes();
    let length = match length {
        [0, n @ 0..=127] => vec![n],
        [0, n] => vec![0x81, n],
        [a, b] => vec![0x82, a, b],
    };
    [&[tag], &length[..], content].concat()
}

fn seq(parts: &[&[u8]]) -> Vec<u8> {
    tlv(0x30, &parts.concat())
}

/// The certificate of a server on 127.0.0.1 that vouches for itself, as in a
/// list, and the server's side of it.
fn certificate(name: &str) -> (String, Arc<ServerConfig>) {
    let ecdsa_sha256 = seq(&[&[0x06, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 2]]);
    let (algorithm, random) = (&ECDSA_P256_SHA256_ASN1_SIGNING, SystemRandom::new());
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(algorithm, &random).unwrap();
    let key = EcdsaKeyPair::from_pkcs8(algorithm, pkcs8.as_ref(), &random).unwrap();
    let common = seq(&[&[0x06, 3, 0x55, 4, 3], &tlv(0x0c, name.as_bytes())]);
    let common = seq(&[&tlv(0x31, &common)]);
    let body = seq(&[
        &[0xa0, 3, 2, 1, 2],
        &[2, 1, 1],
        &ecdsa_sha256,
        &common,
        &seq(&[
            &tlv(0x18, b"20200101000000Z"),
            &tlv(0x18, b"20990101000000Z"),
        ]),
        &common,
        &seq(&[
            &seq(&[
                &[0x06, 7, 0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1],
                &[0x06, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7],
            ]),
            &tlv(0x03, &[&[0], key.public_key().as_ref()].concat()),
        ]),
        &tlv(
            0xa3,
            &seq(&[
                &seq(&[
                    &[0x06, 3, 0x55, 0x1d, 19, 1, 1, 0xff],
                    &tlv(4, &seq(&[&[1, 1, 0xff]])),
                ]),
                &seq(&[
                    &[0x06, 3, 0x55, 0x1d, 17],
                    &tlv(4, &seq(&[&[0x87, 4, 127, 0, 0, 1]])),
                ]),
            ]),
        ),
    ]);
    let signature = key.sign(&random, &body).unwrap();
    let der = seq(&[
        &body,
        &ecdsa_sha256,
        &tlv(0x03, &[&[0], signature.as_ref()].concat()),
    ]);
    let text = STANDARD.encode(&der);
    let lines: Vec<_> = text
        .as_bytes()
        .chunks(64)
        .map(|l| str::from_utf8(l).unwrap())
        .collect();
    let pem = format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        lines.join("\n")
    );
    #[expect(deprecated, reason = "the provider of the rest of the daemon")]
    let provider = rustls::crypto::ring::default_provider();
    let key = PrivatePkcs8KeyDer::from(pkcs8.as_ref().to_vec()).into();
    let config = ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(der)], key)
        .unwrap();
    (pem, Arc::new(config))
}

#[test]
fn trackers_with_certificates() {
    let program = dcbt!();
    run_for(Duration::from_secs(120), async {
        let (package, data, place) = (Scratch::new(), data(), Scratch::new());
        let [first, second, unknown] = ["First", "Second", "Unknown"].map(certificate);
        let list = package.join("cacert.pem");
        fs::write(&list, format!("{}{}", first.0, second.0)).unwrap();
        let lookup: Lookup = Arc::new(|_| Box::pin(std::future::ready(Ok(Vec::new()))));
        let net = Net::with(Roots::load(&list), lookup, Arc::new(|| Ok(Vec::new())));
        let user = dcd_sidecar::account(&program, USER);
        let engine = TorrentEngine::with(&program, &data, user, global(), net, hasty());
        let session = up(&engine, None).await;
        let bt = Bt { engine, session };
        let mut trackers = Vec::new();
        for (name, (_, config)) in [("first", first), ("second", second), ("unknown", unknown)] {
            let tracker = Tracker::with_certificate(config).await;
            let url = tracker.url().replace("http:", "https:");
            let torrent = torrent_with(name, &[("a", &random(PIECE))], &url, PIECE);
            let hash = bt.run(request(&torrent, &place.join(name))).await;
            trackers.push((hash, tracker));
        }
        for (torrent, tracker) in &trackers[..2] {
            within(SOON, "an announce", async || tracker.count(torrent) > 0).await;
        }
        let (torrent, tracker) = &trackers[2];
        within(SOON, "it is refused", async || {
            let of = bt.session.trackers(torrent).await.unwrap();
            of[0].fails > 0 && of[0].message == TRACKER_CERTIFICATE
        })
        .await;
        assert_eq!(tracker.count(torrent), 0);
        bt.stop().await;
    });
}
