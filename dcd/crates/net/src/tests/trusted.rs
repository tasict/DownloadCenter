//! Servers that show a certificate the administrator trusts itself, not an
//! authority behind it. `openssl req -x509` makes such certificates.

use rustls::version::{TLS12, TLS13};

use super::certificates::kind_of;
use super::pki::*;
use super::world::*;
use crate::{CertificateProblem as Problem, ErrorKind, Net, Roots};

const URL: &str = "public.example";

fn net(roots: Roots) -> Net {
    let local: &[&str] = &["127.0.0.1"];
    net_with(roots, &[(URL, local), ("else.example", local)]).0
}

/// Trusts `trusted`, asks a server that shows `chain` and signs with `key`.
async fn ask(trusted: &[&[u8]], chain: Vec<Vec<u8>>, key: &Key) -> Result<(), ErrorKind> {
    let at = https_server("127.0.0.1:0", server(chain, key)).await;
    let url = format!("https://{URL}:{}/", at.port());
    kind_of(&net(trusting_all(trusted)), &url).await
}

fn says(authority: Option<bool>) -> Says<'static> {
    Says {
        authority,
        ..Says::default()
    }
}

const KINDS: [Option<bool>; 3] = [Some(true), Some(false), None];

#[tokio::test]
async fn accepted() {
    let key = Key::new();
    for authority in KINDS {
        let der = says(authority).by_itself(&key);
        for version in [&TLS12, &TLS13] {
            let config = server_with(vec![der.clone()], &key, &[version]);
            let at = https_server("127.0.0.1:0", config).await;
            let net = net(trusting_all(&[&der]));
            for host in [URL, "127.0.0.1"] {
                let url = format!("https://{host}:{}/", at.port());
                assert_eq!(kind_of(&net, &url).await, Ok(()), "{authority:?} {host}");
            }
        }
        // Signed by an authority nobody knows, it is still the one trusted
        let unknown = Authority::new("unknown");
        let der = unknown.sign(&says(authority), &key);
        assert_eq!(ask(&[&der], vec![der.clone()], &key).await, Ok(()));
    }
}

/// Being trusted replaces the authority and nothing else.
#[tokio::test]
async fn refused() {
    let key = Key::new();
    let other = Key::new();
    for authority in KINDS {
        let good = says(authority);
        for (what, bad, problem) in [
            (
                "expired",
                Says {
                    valid: EXPIRED,
                    ..good.clone()
                },
                Problem::Expired,
            ),
            (
                "later",
                Says {
                    valid: LATER,
                    ..good.clone()
                },
                Problem::NotYetValid,
            ),
            (
                "another name",
                Says {
                    names: &["else.example"],
                    ..good.clone()
                },
                Problem::OtherName,
            ),
            (
                "no name at all",
                Says {
                    names: &[],
                    ..good.clone()
                },
                if authority == Some(true) {
                    Problem::Other
                } else {
                    Problem::OtherName
                },
            ),
            (
                "for clients",
                Says {
                    more: vec![extension(37, false, &seq(&[CLIENTS]))],
                    ..good.clone()
                },
                Problem::Other,
            ),
            (
                "a critical extension nobody knows",
                Says {
                    more: vec![extension(99, true, &[5, 0])],
                    ..good.clone()
                },
                Problem::Other,
            ),
        ] {
            let der = bad.by_itself(&key);
            let got = ask(&[&der], vec![der.clone()], &key).await;
            assert_eq!(
                got,
                Err(ErrorKind::Certificate(problem)),
                "{authority:?} {what}"
            );
        }
        let der = good.by_itself(&key);
        // A copy of the certificate, without its key
        for version in [&TLS12, &TLS13] {
            let config = server_with(vec![der.clone()], &other, &[version]);
            let at = https_server("127.0.0.1:0", config).await;
            let url = format!("https://{URL}:{}/", at.port());
            let got = kind_of(&net(trusting_all(&[&der])), &url).await;
            assert_eq!(
                got,
                Err(ErrorKind::Certificate(Problem::Other)),
                "{authority:?} copy"
            );
        }
        // The same subject and key, and nobody trusts it
        let sibling = good.by_itself(&key);
        let unknown = if authority == Some(true) {
            Problem::Other
        } else {
            Problem::UnknownIssuer
        };
        for trusted in [&[&der[..]][..], &[]] {
            let got = ask(trusted, vec![sibling.clone()], &key).await;
            assert_eq!(
                got,
                Err(ErrorKind::Certificate(unknown)),
                "{authority:?} sibling, {} trusted",
                trusted.len()
            );
        }
        // The trusted one shown along with it does not help
        let got = ask(&[&der], vec![sibling, der.clone()], &key).await;
        assert_eq!(
            got,
            Err(ErrorKind::Certificate(unknown)),
            "{authority:?} chain"
        );
    }
}

/// serverAuth, clientAuth and any purpose.
const SERVERS: &[u8] = &[0x06, 8, 0x2b, 6, 1, 5, 5, 7, 3, 1];
const CLIENTS: &[u8] = &[0x06, 8, 0x2b, 6, 1, 5, 5, 7, 3, 2];
const ANY: &[u8] = &[0x06, 4, 0x55, 0x1d, 37, 0];

#[tokio::test]
async fn purposes() {
    let key = Key::new();
    for purposes in [&[CLIENTS, SERVERS][..], &[ANY]] {
        let der = Says {
            more: vec![extension(37, true, &seq(purposes))],
            ..says(Some(true))
        };
        let der = der.by_itself(&key);
        assert_eq!(ask(&[&der], vec![der.clone()], &key).await, Ok(()));
    }
}

/// Whoever holds the key of a trusted server does not become an authority for
/// other hosts, unless the certificate says that it is one.
#[tokio::test]
async fn servers_are_no_authorities() {
    let (theirs, key) = (Key::new(), Key::new());
    let may_sign = |usage: u8| extension(15, true, &[3, 2, 0, usage]);
    for (what, trusted, good) in [
        ("an authority", says(Some(true)), true),
        ("a server", says(Some(false)), false),
        ("it does not say", says(None), false),
        (
            "an authority that signs certificates",
            Says {
                more: vec![may_sign(0b0000_0110)],
                ..says(Some(true))
            },
            true,
        ),
        (
            "an authority that signs lists only",
            Says {
                more: vec![may_sign(0b0000_0010)],
                ..says(Some(true))
            },
            false,
        ),
    ] {
        let trusted = Says {
            subject: "trusted",
            names: &["else.example"],
            ..trusted
        };
        let trusted = trusted.by_itself(&theirs);
        let leaf = says(None).by(&key, "trusted", &theirs);
        let got = ask(&[&trusted], vec![leaf], &key).await;
        let want = if good {
            Ok(())
        } else {
            Err(ErrorKind::Certificate(Problem::UnknownIssuer))
        };
        assert_eq!(got, want, "{what}");
    }
}
