//! What is read out of certificates.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rustls::client::verify_server_cert_signed_by_trust_anchor as verify;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::{CertificateError, Error, RootCertStore};

use super::pki::*;
use crate::certificate::{PublicKey, provider};
use crate::{Certificate, certificates};

fn packaged() -> Vec<CertificateDer<'static>> {
    CertificateDer::pem_slice_iter(include_bytes!("../../../../../shared/certs/cacert.pem"))
        .map(Result::unwrap)
        .collect()
}

/// Made with openssl: an authority's with every extension that is read. Its key
/// is gone.
const FIXED: &str = "\
    MIICkTCCAjagAwIBAgIURFHUcFACZft8U21M6bk4mbinTfIwCgYIKoZIzj0EAwIwGTEXMBUGA1UEAwwOc2VydmVyLm\
    V4YW1wbGUwHhcNMjYxMjIzMDc1MTA4WhcNMzYxMjIwMDc1MTA4WjAZMRcwFQYDVQQDDA5zZXJ2ZXIuZXhhbXBsZTBZ\
    MBMGByqGSM49AgEGCCqGSM49AwEHA0IABHvgVTpmz1ttXRbhVTGvXeExTDw2mPMMYpDYYSg4i4/8GDPyjD5ubYxvNi\
    EHyhgOVWiGhSuVnDLaq3Uw9rniKoKjggFaMIIBVjAfBgNVHREEGDAWgg5zZXJ2ZXIuZXhhbXBsZYcEwAACATASBgNV\
    HRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQEAwIChDAdBgNVHSUEFjAUBggrBgEFBQcDAQYIKwYBBQUHAwIwHQYDVR\
    0OBBYEFIde4owSyMnN6dzHOspRsdl6lealMFQGA1UdIwRNMEuAFIde4owSyMnN6dzHOspRsdl6lealoR2kGzAZMRcw\
    FQYDVQQDDA5zZXJ2ZXIuZXhhbXBsZYIURFHUcFACZft8U21M6bk4mbinTfIwewYIKwYBBQUHAQEEbzBtMCAGCCsGAQ\
    UFBzABhhRodHRwOi8vb2NzcC5leGFtcGxlLzAjBggrBgEFBQcwAoYXaHR0cDovL2NhLmV4YW1wbGUvMS5jcnQwJAYI\
    KwYBBQUHMAKGGGh0dHBzOi8vY2EuZXhhbXBsZS8yLmNydDAKBggqhkjOPQQDAgNJADBGAiEAgCGuhKRtR3g2O3g9Y3\
    kW9VAst//wUwdRkecaKmbqHbsCIQC1BQYK+aP2AYO5PMLbTDnroCl1lGjN/mf4Eayg16IYBg==";

/// When rustls takes the certificate to begin and end.
fn times(der: &CertificateDer<'_>) -> Option<(i64, i64)> {
    let at = |now: u64| {
        let certificate = ParsedCertificate::try_from(der).ok()?;
        let now = UnixTime::since_unix_epoch(std::time::Duration::from_secs(now));
        let algorithms = provider().signature_verification_algorithms.all;
        verify(&certificate, &RootCertStore::empty(), &[], now, algorithms).err()
    };
    let seconds = |t: UnixTime| i64::try_from(t.as_secs()).unwrap();
    let Some(Error::InvalidCertificate(CertificateError::NotValidYetContext {
        not_before, ..
    })) = at(0)
    else {
        return None;
    };
    let Some(Error::InvalidCertificate(CertificateError::ExpiredContext { not_after, .. })) =
        at(1 << 40)
    else {
        return None;
    };
    Some((seconds(not_before), seconds(not_after)))
}

/// Real ones: strict, and still nothing of what is in use is refused.
#[test]
fn the_packaged_list() {
    let all = packaged();
    assert!(all.len() >= 100);
    let mut signed = 0;
    for der in &all {
        let certificate = Certificate::read(der).unwrap();
        assert_eq!(
            Some((certificate.not_before, certificate.not_after)),
            times(der)
        );
        let mut store = RootCertStore::empty();
        store.add(der.clone()).unwrap();
        let anchor = &store.roots[0];
        assert!(certificate.subject.ends_with(&anchor.subject));
        assert_eq!(certificate.subject, certificate.issuer);
        assert!(certificate.may_sign() && !certificate.names_hosts());
        let key = PublicKey::read(&anchor.subject_public_key_info).unwrap();
        assert_eq!(key.algorithm, certificate.key().algorithm);
        // Some still have a SHA-1 signature, which nobody needs to check
        signed += usize::from(certificate.is_signed_by(&certificate));
        let others = all.iter().filter(|other| *other != der);
        for other in others.filter_map(|o| Certificate::read(o)) {
            assert!(!certificate.is_signed_by(&other) || other.subject == certificate.issuer);
        }
    }
    assert!(signed * 10 >= all.len() * 8, "{signed} of {}", all.len());
}

/// The same in what `openssl crl2pkcs7 -nocrl` makes of it.
const BUNDLED: &str = "\
    MIICwAYJKoZIhvcNAQcCoIICsTCCAq0CAQExADALBgkqhkiG9w0BBwGgggKVMIICkTCCAjagAwIBAgIURFHUcFACZf\
    t8U21M6bk4mbinTfIwCgYIKoZIzj0EAwIwGTEXMBUGA1UEAwwOc2VydmVyLmV4YW1wbGUwHhcNMjYxMjIzMDc1MTA4\
    WhcNMzYxMjIwMDc1MTA4WjAZMRcwFQYDVQQDDA5zZXJ2ZXIuZXhhbXBsZTBZMBMGByqGSM49AgEGCCqGSM49AwEHA0\
    IABHvgVTpmz1ttXRbhVTGvXeExTDw2mPMMYpDYYSg4i4/8GDPyjD5ubYxvNiEHyhgOVWiGhSuVnDLaq3Uw9rniKoKj\
    ggFaMIIBVjAfBgNVHREEGDAWgg5zZXJ2ZXIuZXhhbXBsZYcEwAACATASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDw\
    EB/wQEAwIChDAdBgNVHSUEFjAUBggrBgEFBQcDAQYIKwYBBQUHAwIwHQYDVR0OBBYEFIde4owSyMnN6dzHOspRsdl6\
    lealMFQGA1UdIwRNMEuAFIde4owSyMnN6dzHOspRsdl6lealoR2kGzAZMRcwFQYDVQQDDA5zZXJ2ZXIuZXhhbXBsZY\
    IURFHUcFACZft8U21M6bk4mbinTfIwewYIKwYBBQUHAQEEbzBtMCAGCCsGAQUFBzABhhRodHRwOi8vb2NzcC5leGFt\
    cGxlLzAjBggrBgEFBQcwAoYXaHR0cDovL2NhLmV4YW1wbGUvMS5jcnQwJAYIKwYBBQUHMAKGGGh0dHBzOi8vY2EuZX\
    hhbXBsZS8yLmNydDAKBggqhkjOPQQDAgNJADBGAiEAgCGuhKRtR3g2O3g9Y3kW9VAst//wUwdRkecaKmbqHbsCIQC1\
    BQYK+aP2AYO5PMLbTDnroCl1lGjN/mf4Eayg16IYBjEA";

const CA_ISSUERS: &[u8] = &[0x06, 8, 0x2b, 6, 1, 5, 5, 7, 0x30, 2];
const OCSP: &[u8] = &[0x06, 8, 0x2b, 6, 1, 5, 5, 7, 0x30, 1];

fn information(entries: &[(&[u8], u8, &str)]) -> Vec<u8> {
    let entries: Vec<_> = entries
        .iter()
        .map(|(method, tag, text)| seq(&[method, &tlv(*tag, text.as_bytes())]))
        .collect();
    let id = [0x06, 8, 0x2b, 6, 1, 5, 5, 7, 1, 1];
    seq(&[&id, &tlv(0x04, &tlv(0x30, &entries.concat()))])
}

#[test]
fn what_the_download_engine_asks() {
    let long = format!("http://ca.example/{}", "a".repeat(1024));
    let der = Says {
        authority: Some(true),
        valid: ("20240229235959Z", "21000301000000Z"),
        more: vec![
            extension(14, false, &tlv(0x04, b"own key")),
            extension(
                35,
                false,
                &seq(&[&tlv(0x80, b"key above"), &tlv(0x82, &[7])]),
            ),
            information(&[
                (OCSP, 0x86, "http://ocsp.example/"),
                (CA_ISSUERS, 0x86, "http://ca.example/1.crt"),
                (CA_ISSUERS, 0x86, "ldap://ca.example/"),
                (CA_ISSUERS, 0x82, "http://name.example/"),
                (CA_ISSUERS, 0x86, "http://ca.example/a b"),
                (CA_ISSUERS, 0x86, "http://ca.example/\u{e9}"),
                (CA_ISSUERS, 0x86, "http://ca.example/\n"),
                (CA_ISSUERS, 0x86, &long),
                (CA_ISSUERS, 0x86, "https://ca.example/2.crt"),
                (CA_ISSUERS, 0x86, "http://ca.example/3.crt"),
                (CA_ISSUERS, 0x86, "http://ca.example/4.crt"),
                (CA_ISSUERS, 0x86, "http://ca.example/5.crt"),
            ]),
        ],
        ..Says::default()
    }
    .by(&Key::new(), "above", &Key::new());
    let certificate = Certificate::read(&der).unwrap();
    assert!(certificate.is_authority());
    assert_eq!(certificate.subject_key_id, Some(&b"own key"[..]));
    assert_eq!(certificate.authority_key_id, Some(&b"key above"[..]));
    assert_eq!(
        certificate.issuer_urls,
        [
            "http://ca.example/1.crt",
            "https://ca.example/2.crt",
            "http://ca.example/3.crt",
            "http://ca.example/4.crt"
        ]
    );
    // date -u -d @1709251199, date -u -d @4107542400
    assert_eq!(certificate.not_before, 1_709_251_199);
    assert_eq!(certificate.not_after, 4_107_542_400);
    assert!(certificate.issuer.ends_with(b"above") && certificate.subject.ends_with(b"server"));

    let plain = Says::default().by_itself(&Key::new());
    let plain = Certificate::read(&plain).unwrap();
    assert!(!plain.is_authority() && plain.issuer_urls.is_empty());
    assert_eq!((plain.subject_key_id, plain.authority_key_id), (None, None));
}

/// Nobody becomes an issuer by having the name, or by being allowed to have a
/// certificate.
#[test]
fn issuers_must_have_signed() {
    let above = Authority::new("above");
    let same_name = Authority::new("above");
    let key = Key::new();
    let leaf = above.sign(&Says::default(), &key);
    let leaf = Certificate::read(&leaf).unwrap();
    let signed_by = |der: &[u8]| leaf.is_signed_by(&Certificate::read(der).unwrap());
    assert!(signed_by(&above.der));
    assert!(!signed_by(&same_name.der));

    // The same key in certificates that say other things about it
    let usage = |bits: &[u8]| vec![extension(15, true, &tlv(0x03, bits))];
    for (authority, more, want) in [
        (Some(true), vec![], true),
        (Some(false), vec![], false),
        (None, vec![], false),
        // Signs certificates and lists; signs lists; says that it is for nothing
        (Some(true), usage(&[1, 0b0000_0110]), true),
        (Some(true), usage(&[1, 0b0000_0010]), false),
        (Some(true), usage(&[7, 0]), true),
    ] {
        let says = Says {
            subject: "above",
            authority,
            more,
            ..Says::default()
        };
        let der = above.sign_as_itself(&says);
        assert_eq!(signed_by(&der), want, "{authority:?} {:?}", says.more);
    }

    // One changed byte in what was signed, or in the signature
    let whole = above.sign(&Says::default(), &key);
    let certificate = Certificate::read(&whole).unwrap();
    assert!(certificate.is_signed_by(&Certificate::read(&above.der).unwrap()));
    let names = whole.windows(6).position(|w| w == b"server").unwrap();
    for at in [names, whole.len() - 1] {
        let mut changed = whole.clone();
        changed[at] ^= 1;
        let changed = Certificate::read(&changed).unwrap();
        assert!(!changed.is_signed_by(&Certificate::read(&above.der).unwrap()));
    }
}

fn bundle(certificates: &[&[u8]]) -> Vec<u8> {
    let signed_data = [0x06, 9, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 2];
    let data = [0x06, 9, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 1];
    let content = seq(&[
        &[0x02, 1, 1],
        &tlv(0x31, &[]),
        &seq(&[&data]),
        &tlv(0xa0, &certificates.concat()),
        &tlv(0x31, &[]),
    ]);
    seq(&[&signed_data, &tlv(0xa0, &content)])
}

#[test]
fn answers_with_issuers() {
    let (a, b) = (Authority::new("a"), Authority::new("b"));
    let both = [CertificateDer::from(&*a.der), CertificateDer::from(&*b.der)];
    assert_eq!(certificates(&a.der), both[..1]);
    assert_eq!(certificates(bundle(&[&a.der, &b.der]).as_slice()), both);
    let text = a.pem() + &b.pem();
    assert_eq!(certificates(text.as_bytes()), both);
    assert_eq!(certificates(format!(" \r\n{text}").as_bytes()), both);

    let fixed = STANDARD.decode(FIXED).unwrap();
    let real = STANDARD.decode(BUNDLED).unwrap();
    assert_eq!(certificates(&real), [CertificateDer::from(fixed)]);

    // What is broken or something else is left out
    let broken = pem(&a.der[..a.der.len() - 1]);
    let other = a.pem().replace("CERTIFICATE", "X509 CRL");
    let text = format!(
        "{broken}{other}-----BEGIN CERTIFICATE-----\n???\n{}",
        b.pem()
    );
    assert_eq!(certificates(text.as_bytes()), both[1..]);
    let junk = tlv(0x30, b"junk");
    assert_eq!(certificates(&bundle(&[&junk, &b.der])), both[1..]);

    let half = &a.der[..a.der.len() / 2];
    let behind = [&a.der[..], &[0]].concat();
    for nothing in [b"junk", &b""[..], half, &behind, &bundle(&[]), &[0x30, 0]] {
        assert_eq!(certificates(nothing), []);
    }

    let many = a.pem().repeat(17);
    assert_eq!(certificates(many.as_bytes()).len(), 16);
    let many = bundle(&[&a.der[..]; 17]);
    assert_eq!(certificates(&many).len(), 16);
    // Longer than any answer that is read
    let long = a.pem() + &" ".repeat(64 << 10);
    assert_eq!(certificates(long.as_bytes()), []);
}

/// The same thing written another way is refused: DER has one way.
#[test]
fn strict() {
    let key = Key::new();
    let read = |more: Vec<Vec<u8>>| {
        let says = Says {
            more,
            ..Says::default()
        };
        Certificate::read(&says.by_itself(&key)).is_some()
    };
    let ids = [0x06, 3, 0x55, 0x1d, 14];
    let own_key = tlv(0x04, &tlv(0x04, b"key"));
    assert!(read(vec![seq(&[&ids, &own_key])]));
    for (what, more) in [
        ("yes is not 0xff", seq(&[&ids, &[1, 1, 1], &own_key])),
        ("something behind it", seq(&[&ids, &own_key, &[5, 0]])),
        (
            "something behind the value",
            seq(&[&ids, &tlv(0x04, &[4, 0, 5, 0])]),
        ),
        ("another kind of value", seq(&[&ids, &tlv(0x04, &[5, 0])])),
        ("nothing", seq(&[&ids])),
        (
            "a length in two bytes that fits in one",
            seq(&[&ids, &[4, 0x81, 5, 4, 3, 1, 2, 3]]),
        ),
        (
            "a length in three bytes that fits in one",
            seq(&[&ids, &[4, 0x82, 0, 5, 4, 3, 1, 2, 3]]),
        ),
        (
            "a number with a byte too many",
            extension(19, true, &seq(&[&[1, 1, 0xff], &[2, 2, 0, 1]])),
        ),
    ] {
        assert!(!read(vec![more]), "{what}");
    }
    let twice = extension(14, false, &tlv(0x04, b"key"));
    assert!(!read(vec![twice.clone(), twice]));
    // What unknown ones say is nobody's business here
    let unknown = extension(99, false, b"\xff\xff");
    assert!(read(vec![unknown.clone()]));
    assert!(!read(vec![unknown.clone(), unknown]));

    let good = Says::default().by_itself(&key);
    assert!(Certificate::read(&good).is_some());
    // 30 82 ll ll: the length with a byte too many, an open one, one too long
    let content = &good[4..];
    for head in [
        &[0x30, 0x83, 0, good[2], good[3]][..],
        &[0x30, 0x80],
        &[0x30, 0x84, 0xff, 0xff, 0xff, 0xff],
        &[0x30, 0x88, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
        &[0x31, 0x82, good[2], good[3]],
    ] {
        assert!(Certificate::read(&[head, content].concat()).is_none());
    }
    assert!(Certificate::read(&[&good[..], &[0]].concat()).is_none());

    for (time, good) in [
        ("20240229000000Z", true),
        ("20000229000000Z", true),
        ("20230229000000Z", false),
        ("21000229000000Z", false),
        ("20240431000000Z", false),
        ("20240001000000Z", false),
        ("20241301000000Z", false),
        ("20240100000000Z", false),
        ("20240101240000Z", false),
        ("20240101006000Z", false),
        ("20240101000060Z", false),
        ("20240101000000", false),
        ("202401010000Z", false),
        ("20240101000000.5Z", false),
        ("2024010100000+Z", false),
        ("20240101000000+0100", false),
    ] {
        let says = Says {
            valid: (time, "20990101000000Z"),
            ..Says::default()
        };
        let der = says.by_itself(&key);
        assert_eq!(Certificate::read(&der).is_some(), good, "{time}");
    }
}

/// Bytes that somebody else chose: they are read or they are not, and never
/// anything else. Where rustls reads the certificate too, it reads the same.
#[test]
fn mutations() {
    let fixed = STANDARD.decode(FIXED).unwrap();
    let parent = Certificate::read(&fixed).unwrap();
    assert!(parent.is_signed_by(&parent));
    let mut bases = vec![fixed.clone()];
    bases.extend(packaged().iter().step_by(29).map(|der| der.to_vec()));
    bases.push(bundle(&[&bases[0], &bases[1]]));
    bases.push(STANDARD.decode(BUNDLED).unwrap());
    bases.push(pem(&fixed).into_bytes());

    let mut random = Random(0x5eed_2026);
    let (mut read, mut both) = (0, 0);
    for round in 0..60_000 {
        let base = random.below(bases.len());
        let mut bytes = bases[base].clone();
        for _ in 0..=random.below(3) {
            mutate(&mut bytes, &mut random);
        }
        let found = certificates(&bytes);
        assert!(found.len() <= 16);
        let Some(certificate) = Certificate::read(&bytes) else {
            continue;
        };
        read += 1;
        assert!(certificate.not_before > -62_200_000_000);
        assert!(certificate.not_after < 253_402_300_800);
        assert!(certificate.issuer_urls.len() <= 4);
        let _ = certificate.key().is_supported();
        if round % 16 == 0 {
            let _ = certificate.is_signed_by(&parent);
            let _ = parent.is_signed_by(&certificate);
        }
        if let Some(times) = times(&CertificateDer::from(&bytes[..])) {
            both += 1;
            assert_eq!(times, (certificate.not_before, certificate.not_after));
        }
    }
    assert!(read > 5_000 && both > 2_000, "{read} read, {both} by both");
}

/// xorshift64*, so that every run is the same.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from((self.next() >> 33) % n as u64).unwrap()
    }
}

fn mutate(bytes: &mut Vec<u8>, random: &mut Random) {
    const ODD: [u8; 12] = [
        0, 1, 0x7f, 0x80, 0x81, 0x82, 0x83, 0x84, 0x88, 0xa0, 0x1f, 0xff,
    ];
    if bytes.is_empty() {
        return;
    }
    let at = random.below(bytes.len());
    let odd = ODD[random.below(ODD.len())];
    match random.below(8) {
        0 => bytes.truncate(at),
        1 => bytes.insert(at, odd),
        2 => {
            bytes.remove(at);
        }
        3 => {
            let end = (at + random.below(32)).min(bytes.len());
            let again = bytes[at..end].to_vec();
            bytes.splice(at..at, again);
        }
        4 | 5 => bytes[at] = odd,
        6 => bytes[at] ^= 1 << random.below(8),
        _ => bytes[at] = bytes[at].wrapping_add(1),
    }
}
