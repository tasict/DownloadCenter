//! Kinds of keys and signatures that cannot be verified here: ECDSA P-521 and
//! RSA with less than 2048 bits. Whoever has such a server has to be told what
//! is wrong with it, and that is not the network.

use std::process::{Child, Command, Stdio};

use rustls::version::{TLS12, TLS13};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::certificates::kind_of;
use super::pki::*;
use super::world::*;
use crate::{CertificateProblem as Problem, ErrorKind, Net, Roots};

fn net(roots: Roots) -> Net {
    net_with(roots, &[("public.example", &["127.0.0.1"])]).0
}

const UNSUPPORTED: Result<(), ErrorKind> = Err(ErrorKind::Certificate(Problem::Unsupported));

#[tokio::test]
async fn is_said() {
    let key = Key::new();
    let with = |public_key: Vec<u8>| Says {
        public_key: Some(public_key),
        ..Says::default()
    };
    let authority = |public_key: Vec<u8>| Says {
        subject: "odd",
        names: &[],
        authority: Some(true),
        ..with(public_key)
    };
    let known = Authority::new("known");
    let signature = |signature| Says {
        signature,
        ..Says::default()
    };
    let small = || rsa_key(1024);
    let mut cases = Vec::new();
    for (what, public_key) in [("P-521", p521_key()), ("RSA 1024", small())] {
        let trusted = with(public_key.clone()).by_itself(&key);
        cases.push((what, trusted.clone(), trusted));
        let signed = known.sign(&with(public_key), &key);
        cases.push((what, known.der.clone(), signed));
    }
    for (what, trusted, kind) in [
        ("signed with P-521", p521_key(), ECDSA_SHA512),
        ("signed with RSA 1024", small(), RSA_SHA256),
    ] {
        let trusted = authority(trusted).by_itself(&key);
        cases.push((what, trusted, signature(kind).by(&key, "odd", &key)));
    }
    for (what, trusted, shown) in cases {
        for version in [&TLS12, &TLS13] {
            let config = server_with(vec![shown.clone()], &key, &[version]);
            let at = https_server("127.0.0.1:0", config).await;
            let url = format!("https://public.example:{}/", at.port());
            let got = kind_of(&net(trusting_all(&[&trusted])), &url).await;
            assert_eq!(got, UNSUPPORTED, "{what}, {version:?}");
        }
    }
}

/// A forged signature made with a kind that is known stays what it is.
#[tokio::test]
async fn forgeries_are_no_excuse() {
    let (key, forger) = (Key::new(), Key::new());
    let known = Authority::new("known");
    let forged = Says::default().by(&key, "known", &forger);
    let at = https_server("127.0.0.1:0", server(vec![forged], &key)).await;
    let url = format!("https://public.example:{}/", at.port());
    let got = kind_of(&net(trusting(&known)), &url).await;
    assert_eq!(got, Err(ErrorKind::Certificate(Problem::Other)));
}

/// A server that only has a P-521 key learns from the first message that it is
/// of no use, and says so with an alert.
#[tokio::test]
async fn alerts() {
    for (description, want) in [
        (40, UNSUPPORTED),
        // An internal error says nothing about certificates
        (80, Err(ErrorKind::Tls)),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut head = [0; 5];
                stream.read_exact(&mut head).await.unwrap();
                let len = u16::from_be_bytes([head[3], head[4]]);
                let mut hello = vec![0; len.into()];
                stream.read_exact(&mut hello).await.unwrap();
                let alert = [0x15, 3, 3, 0, 2, 2, description];
                stream.write_all(&alert).await.unwrap();
            }
        });
        let url = format!("https://public.example:{port}/");
        assert_eq!(kind_of(&net(no_roots()), &url).await, want, "{description}");
    }
}

/// The same with a server that is not rustls, and with the certificates people
/// make for it. Without an openssl there is nothing to see here.
#[tokio::test]
async fn openssl() {
    if Command::new("openssl").arg("version").output().is_err() {
        eprintln!("no openssl, nothing checked");
        return;
    }
    const OK: Result<(), ErrorKind> = Ok(());
    const P256: &[&str] = &["ec", "ec_paramgen_curve:P-256"];
    const P384: &[&str] = &["ec", "ec_paramgen_curve:P-384"];
    const P521: &[&str] = &["ec", "ec_paramgen_curve:P-521"];
    // `req -x509` marks its certificates as an authority's unless told not to
    for (key, authority, want) in [
        (P256, "TRUE", OK),
        (P256, "FALSE", OK),
        (P384, "TRUE", OK),
        (&["rsa:2048"], "TRUE", OK),
        (&["rsa:2048"], "FALSE", OK),
        (&["ed25519"], "TRUE", OK),
        (P521, "TRUE", UNSUPPORTED),
        (P521, "FALSE", UNSUPPORTED),
        (&["rsa:1024"], "TRUE", UNSUPPORTED),
        (&["rsa:1024"], "FALSE", UNSUPPORTED),
    ] {
        let config = Scratch::new(&format!(
            "[req]\ndistinguished_name=n\nx509_extensions=e\n[n]\n[e]\n\
             subjectAltName=DNS:public.example\nbasicConstraints=critical,CA:{authority}\n\
             subjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n"
        ));
        let (private, file) = (Scratch::new(""), Scratch::new(""));
        let mut make = Command::new("openssl");
        make.args(["req", "-x509", "-nodes", "-days", "30", "-subj", "/CN=nas"]);
        make.args(["-newkey", key[0]]);
        make.args(key.get(1).iter().flat_map(|o| ["-pkeyopt", o]));
        make.arg("-config").arg(&*config);
        make.arg("-keyout").arg(&*private).arg("-out").arg(&*file);
        let made = make.output().unwrap();
        assert!(made.status.success(), "{key:?}: {made:?}");
        for version in ["-tls1_2", "-tls1_3"] {
            let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = free.local_addr().unwrap().port();
            drop(free);
            let mut serve = Command::new("openssl");
            serve.args(["s_server", "-quiet", "-www", version]);
            serve.arg("-accept").arg(format!("127.0.0.1:{port}"));
            // So that it takes the short key at all
            serve.args(["-cipher", "DEFAULT@SECLEVEL=0"]);
            serve.arg("-key").arg(&*private).arg("-cert").arg(&*file);
            serve.stdin(Stdio::null()).stdout(Stdio::null());
            let _server = Running(serve.stderr(Stdio::null()).spawn().unwrap());
            let net = net(Roots::load(&file));
            let url = format!("https://public.example:{port}/");
            let mut tries = 0;
            let got = loop {
                let got = net.send(&get(&url, OPEN)).await;
                let got = got.map(|_| ()).map_err(|e| e.kind().clone());
                tries += 1;
                if got != Err(ErrorKind::Refused) || tries > 100 {
                    break got;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            };
            assert_eq!(got, want, "{key:?}, CA:{authority}, {version}");
        }
    }
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
