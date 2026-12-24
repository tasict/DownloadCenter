//! What is read out of certificates here, beside what rustls checks: whether a
//! trusted one is still valid, and who signed one whose issuer a server forgot
//! to send.

use std::collections::HashSet;

use rustls::crypto::{CryptoProvider, ring};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;

/// The longest certificate, and the longest answer with certificates.
const MAX_LEN: usize = 64 << 10;
/// How many certificates are taken from one answer.
const MAX_CERTIFICATES: usize = 16;
/// How many addresses of an issuer are read, and how long they may be.
const MAX_ISSUER_URLS: usize = 4;
const MAX_ISSUER_URL: usize = 1024;

const BOOLEAN: u8 = 0x01;
const INTEGER: u8 = 0x02;
const BIT_STRING: u8 = 0x03;
const OCTET_STRING: u8 = 0x04;
const OBJECT_ID: u8 = 0x06;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;
const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;

/// The extensions that are read.
const SUBJECT_KEY_ID: &[u8] = &[0x55, 0x1d, 14];
const KEY_USAGE: &[u8] = &[0x55, 0x1d, 15];
const SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1d, 17];
const BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 19];
const AUTHORITY_KEY_ID: &[u8] = &[0x55, 0x1d, 35];
const EXTENDED_KEY_USAGE: &[u8] = &[0x55, 0x1d, 37];
const AUTHORITY_INFO_ACCESS: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 1, 1];

/// Tag n of the context, for a value and for something with parts.
const fn context(n: u8) -> u8 {
    0x80 | n
}
const fn context_parts(n: u8) -> u8 {
    0xa0 | n
}

/// Reads DER from the front. Everything that is not exactly DER ends with
/// `None`: lengths that are not the shortest possible, that are open, or that
/// go past the end. Nothing here calls itself, so nesting costs nothing.
#[derive(Clone, Copy)]
struct Der<'a>(&'a [u8]);

impl<'a> Der<'a> {
    /// The next value: its tag, what is in it, and all of it.
    fn next(&mut self) -> Option<(u8, &'a [u8], &'a [u8])> {
        let (&tag, rest) = self.0.split_first()?;
        // Tags of more than a byte do not occur in certificates
        if tag & 0x1f == 0x1f {
            return None;
        }
        let (len, rest) = match *rest {
            [n, ref rest @ ..] if n < 0x80 => (usize::from(n), rest),
            [0x81, n, ref rest @ ..] if n >= 0x80 => (usize::from(n), rest),
            [0x82, a, b, ref rest @ ..] if a > 0 => (usize::from(u16::from_be_bytes([a, b])), rest),
            _ => return None,
        };
        let (content, after) = rest.split_at_checked(len)?;
        let (whole, _) = self.0.split_at_checked(self.0.len() - after.len())?;
        self.0 = after;
        Some((tag, content, whole))
    }

    fn take(&mut self, tag: u8) -> Option<&'a [u8]> {
        self.next().filter(|v| v.0 == tag).map(|v| v.1)
    }

    /// The next value when it has this tag.
    fn optional(&mut self, tag: u8) -> Option<Option<&'a [u8]>> {
        if self.0.first() == Some(&tag) {
            self.take(tag).map(Some)
        } else {
            Some(None)
        }
    }

    /// The parts of a value that has to be there.
    fn open(&mut self, tag: u8) -> Option<Der<'a>> {
        self.take(tag).map(Der)
    }

    fn integer(&mut self) -> Option<&'a [u8]> {
        self.take(INTEGER).filter(|n| match n {
            [] => false,
            // Written with a byte too many
            [0, b, ..] => *b >= 0x80,
            [0xff, b, ..] => *b < 0x80,
            _ => true,
        })
    }

    /// A string of whole bytes.
    fn bits(&mut self) -> Option<&'a [u8]> {
        self.take(BIT_STRING)?.strip_prefix(&[0])
    }

    fn boolean(&mut self) -> Option<bool> {
        // "No" may be left out; some write it down all the same
        match self.optional(BOOLEAN)? {
            None | Some([0]) => Some(false),
            Some([0xff]) => Some(true),
            Some(_) => None,
        }
    }

    fn end(self) -> Option<()> {
        self.0.is_empty().then_some(())
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A public key as it stands in a certificate.
#[derive(Clone, Copy)]
pub(crate) struct PublicKey<'a> {
    pub algorithm: &'a [u8],
    key: &'a [u8],
}

impl<'a> PublicKey<'a> {
    /// Reads what is in a SubjectPublicKeyInfo.
    pub(crate) fn read(info: &'a [u8]) -> Option<PublicKey<'a>> {
        let mut info = Der(info);
        let (algorithm, key) = (info.take(SEQUENCE)?, info.bits()?);
        info.end()?;
        Some(PublicKey { algorithm, key })
    }

    /// Whether signatures made with this key can be verified here at all: an
    /// algorithm that is known, and for RSA a length that is. A key that is too
    /// short looks like a wrong signature otherwise.
    pub(crate) fn is_supported(&self) -> bool {
        let algorithms = provider().signature_verification_algorithms.all;
        let mut ids = algorithms.iter().map(|a| a.public_key_alg_id());
        // Only the key of RSA is a sequence, and its modulus comes first
        let modulus = Der(self.key)
            .open(SEQUENCE)
            .and_then(|mut key| key.integer());
        ids.any(|id| id.as_ref() == self.algorithm)
            && modulus.is_none_or(|n| {
                let n = n.strip_prefix(&[0]).unwrap_or(n);
                (256..=1024).contains(&n.len())
            })
    }
}

/// A certificate, read far enough for the questions asked here. Nothing of it
/// has been verified.
#[derive(Clone)]
pub struct Certificate<'a> {
    signed: &'a [u8],
    algorithm: &'a [u8],
    signature: &'a [u8],
    key: PublicKey<'a>,
    /// The names as they are encoded, to be compared byte by byte.
    pub issuer: &'a [u8],
    pub subject: &'a [u8],
    /// Seconds since 1970; valid at both and in between.
    pub not_before: i64,
    pub not_after: i64,
    /// Names the key that signed this certificate, and the key it is for.
    pub authority_key_id: Option<&'a [u8]>,
    pub subject_key_id: Option<&'a [u8]>,
    /// Where the certificate of the issuer can be fetched: the first few http
    /// and https addresses.
    pub issuer_urls: Vec<&'a str>,
    /// `None` when it does not say whether it is for an authority.
    authority: Option<bool>,
    /// Whether its key may sign certificates, when it says what it is for.
    signs_certificates: Option<bool>,
    /// Whether it may be a server's, when it says what it is for.
    serves: Option<bool>,
    version_3: bool,
    names_hosts: bool,
}

impl<'a> Certificate<'a> {
    /// Reads one certificate in DER with nothing behind it.
    pub fn read(der: &'a [u8]) -> Option<Certificate<'a>> {
        if der.len() > MAX_LEN {
            return None;
        }
        let mut all = Der(der);
        let mut whole = all.open(SEQUENCE)?;
        all.end()?;
        let (tag, content, signed) = whole.next()?;
        let algorithm = whole.take(SEQUENCE)?;
        let signature = whole.bits()?;
        whole.end()?;
        if tag != SEQUENCE {
            return None;
        }

        let mut body = Der(content);
        let version = match body.optional(context_parts(0))? {
            None => 0,
            Some(version) => {
                let mut version = Der(version);
                let number = version.integer()?;
                version.end()?;
                match number {
                    [n @ 0..=2] => *n,
                    _ => return None,
                }
            }
        };
        body.integer()?;
        if body.take(SEQUENCE)? != algorithm {
            return None;
        }
        let issuer = body.next().filter(|v| v.0 == SEQUENCE)?.2;
        let mut valid = body.open(SEQUENCE)?;
        let (not_before, not_after) = (time(&mut valid)?, time(&mut valid)?);
        valid.end()?;
        let subject = body.next().filter(|v| v.0 == SEQUENCE)?.2;
        let key = PublicKey::read(body.take(SEQUENCE)?)?;
        if version > 0 {
            // Numbers for issuer and subject that nobody uses
            body.optional(context(1))?;
            body.optional(context(2))?;
        }
        let extensions = if version == 2 {
            body.optional(context_parts(3))?
        } else {
            None
        };
        body.end()?;

        let mut certificate = Certificate {
            signed,
            algorithm,
            signature,
            key,
            issuer,
            subject,
            not_before,
            not_after,
            authority_key_id: None,
            subject_key_id: None,
            issuer_urls: Vec::new(),
            authority: None,
            signs_certificates: None,
            serves: None,
            version_3: version == 2,
            names_hosts: false,
        };
        if let Some(extensions) = extensions {
            certificate.read_extensions(Der(extensions))?;
        }
        Some(certificate)
    }

    fn read_extensions(&mut self, mut outer: Der<'a>) -> Option<()> {
        let mut list = outer.open(SEQUENCE)?;
        outer.end()?;
        let mut seen = HashSet::new();
        while !list.is_empty() {
            let mut extension = list.open(SEQUENCE)?;
            let id = extension.take(OBJECT_ID)?;
            extension.boolean()?;
            let mut value = extension.open(OCTET_STRING)?;
            extension.end()?;
            // Twice the same, and it would depend on the reader which counts
            if !seen.insert(id) {
                return None;
            }
            match id {
                SUBJECT_KEY_ID => self.subject_key_id = Some(value.take(OCTET_STRING)?),
                KEY_USAGE => self.signs_certificates = key_usage(value.take(BIT_STRING)?)?,
                SUBJECT_ALT_NAME => self.names_hosts = names_hosts(value.open(SEQUENCE)?)?,
                BASIC_CONSTRAINTS => {
                    let mut constraints = value.open(SEQUENCE)?;
                    self.authority = Some(constraints.boolean()?);
                    if !constraints.is_empty() {
                        constraints.integer()?;
                    }
                    constraints.end()?;
                }
                AUTHORITY_KEY_ID => {
                    let mut issuer = value.open(SEQUENCE)?;
                    self.authority_key_id = issuer.optional(context(0))?;
                    while !issuer.is_empty() {
                        issuer.next()?;
                    }
                }
                EXTENDED_KEY_USAGE => self.serves = Some(purposes(value.open(SEQUENCE)?)?),
                AUTHORITY_INFO_ACCESS => self.issuer_urls = issuer_urls(value.open(SEQUENCE)?)?,
                _ => continue,
            }
            value.end()?;
        }
        Some(())
    }

    /// Whether it says that it is for an authority.
    pub fn is_authority(&self) -> bool {
        self.authority == Some(true)
    }

    /// Whether its key may sign other certificates. Those of the first versions
    /// could not say so.
    pub(crate) fn may_sign(&self) -> bool {
        self.authority.unwrap_or(!self.version_3) && self.signs_certificates != Some(false)
    }

    /// Whether it may be shown by a server.
    pub(crate) fn may_serve(&self) -> bool {
        self.serves != Some(false)
    }

    /// Whether it names hosts it is for.
    pub(crate) fn names_hosts(&self) -> bool {
        self.names_hosts
    }

    /// Whether the owner of `issuer` signed this one and may do that. False as
    /// well for signatures that are not supported (ECDSA P-521 or with SHA-512,
    /// RSA below 2048 bits, SHA-1). Says nothing about whether `issuer` is
    /// trusted, valid, or has the name this one gives.
    pub fn is_signed_by(&self, issuer: &Certificate<'_>) -> bool {
        issuer.may_sign()
            && provider()
                .signature_verification_algorithms
                .all
                .iter()
                .filter(|a| {
                    a.signature_alg_id().as_ref() == self.algorithm
                        && a.public_key_alg_id().as_ref() == issuer.key.algorithm
                })
                .any(|a| {
                    a.verify_signature(issuer.key.key, self.signed, self.signature)
                        .is_ok()
                })
    }

    pub(crate) fn key(&self) -> PublicKey<'a> {
        self.key
    }
}

/// Whether certificates may be signed. No use at all counts as not saying.
fn key_usage(bits: &[u8]) -> Option<Option<bool>> {
    let (unused, bytes) = bits.split_first()?;
    if *unused > 7 || (bytes.is_empty() && *unused > 0) {
        return None;
    }
    let any = bytes.iter().any(|b| *b != 0);
    Some(any.then(|| bytes[0] & 0b0000_0100 != 0))
}

/// Whether there is a host or an address among the names. Some authorities have
/// their mail address there.
fn names_hosts(mut list: Der<'_>) -> Option<bool> {
    let mut hosts = false;
    while !list.is_empty() {
        let (tag, _, _) = list.next()?;
        hosts |= tag == context(2) || tag == context(7);
    }
    Some(hosts)
}

fn purposes(mut list: Der<'_>) -> Option<bool> {
    const SERVER: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 3, 1];
    const ANY: &[u8] = &[0x55, 0x1d, 37, 0];
    let mut serves = false;
    while !list.is_empty() {
        let purpose = list.take(OBJECT_ID)?;
        serves |= purpose == SERVER || purpose == ANY;
    }
    Some(serves)
}

fn issuer_urls(mut list: Der<'_>) -> Option<Vec<&str>> {
    const ISSUER: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 0x30, 2];
    let mut urls = Vec::new();
    while !list.is_empty() {
        let mut entry = list.open(SEQUENCE)?;
        let method = entry.take(OBJECT_ID)?;
        let (tag, address, _) = entry.next()?;
        entry.end()?;
        // Uniform resource identifiers are number 6 of the kinds of names
        let url = str::from_utf8(address).ok().filter(|url| {
            tag == context(6)
                && method == ISSUER
                && url.len() <= MAX_ISSUER_URL
                && url.bytes().all(|c| c.is_ascii_graphic())
                && (url.starts_with("http://") || url.starts_with("https://"))
        });
        if urls.len() < MAX_ISSUER_URLS {
            urls.extend(url);
        }
    }
    Some(urls)
}

/// A time in the only two forms that certificates may have, in seconds since
/// 1970.
fn time(from: &mut Der<'_>) -> Option<i64> {
    let (tag, text, _) = from.next()?;
    let digits = text.strip_suffix(b"Z")?;
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let two = |at: usize| i64::from(digits[at] - b'0') * 10 + i64::from(digits[at + 1] - b'0');
    let (year, at) = match (tag, digits.len()) {
        (UTC_TIME, 12) => (two(0) + if two(0) >= 50 { 1900 } else { 2000 }, 2),
        (GENERALIZED_TIME, 14) => (two(0) * 100 + two(2), 4),
        _ => return None,
    };
    let (month, day) = (two(at), two(at + 2));
    let (hour, minute, second) = (two(at + 4), two(at + 6), two(at + 8));
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if !(1..=days).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // Years that begin in March have the leap day at their end
    let (year, month) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let leaps = year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400);
    let days = 365 * year + leaps + (153 * month + 2) / 5 + day - 719_469;
    Some(((days * 24 + hour) * 60 + minute) * 60 + second)
}

/// The certificates in a PEM text. What is broken is left out, and nothing else:
/// a block without an end does not take the next one with it.
pub(crate) fn from_pem(text: &[u8]) -> Vec<CertificateDer<'static>> {
    const BEGIN: &[u8] = b"-----BEGIN ";
    let starts: Vec<_> = (0..text.len())
        .filter(|&at| text[at..].starts_with(BEGIN))
        .filter(|&at| at == 0 || matches!(text[at - 1], b'\n' | b'\r'))
        .collect();
    let ends = starts.iter().skip(1).copied().chain([text.len()]);
    starts
        .iter()
        .zip(ends)
        .filter_map(|(&start, end)| CertificateDer::from_pem_slice(&text[start..end]).ok())
        .collect()
}

/// The certificates in what the address of an issuer answers: one in DER, some
/// in PEM, or a PKCS#7 bundle (`.p7c`). What cannot be read is left out.
pub fn certificates(answer: &[u8]) -> Vec<CertificateDer<'static>> {
    if answer.len() > MAX_LEN {
        return Vec::new();
    }
    let good = |der: &CertificateDer<'_>| Certificate::read(der).is_some();
    if answer.trim_ascii_start().starts_with(b"-----BEGIN") {
        return from_pem(answer)
            .into_iter()
            .filter(good)
            .take(MAX_CERTIFICATES)
            .collect();
    }
    if Certificate::read(answer).is_some() {
        return vec![CertificateDer::from(answer.to_vec())];
    }
    bundled(answer)
        .unwrap_or_default()
        .into_iter()
        .map(|der| CertificateDer::from(der.to_vec()))
        .filter(good)
        .take(MAX_CERTIFICATES)
        .collect()
}

/// The values in the place for certificates of a PKCS#7 SignedData (RFC 2315).
fn bundled(answer: &[u8]) -> Option<Vec<&[u8]>> {
    const SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 2];
    let mut all = Der(answer);
    let mut info = all.open(SEQUENCE)?;
    all.end()?;
    if info.take(OBJECT_ID)? != SIGNED_DATA {
        return None;
    }
    let mut content = info.open(context_parts(0))?;
    let mut data = content.open(SEQUENCE)?;
    data.integer()?;
    data.take(SET)?;
    data.take(SEQUENCE)?;
    let mut list = data.open(context_parts(0))?;
    let mut found = Vec::new();
    while let Some((_, _, whole)) = list.next() {
        found.push(whole);
    }
    Some(found)
}

/// Everything about keys and signatures comes from here.
#[expect(
    deprecated,
    reason = "ring lacks post-quantum key exchange; the other provider needs CMake"
)]
pub(crate) fn provider() -> CryptoProvider {
    ring::default_provider()
}
