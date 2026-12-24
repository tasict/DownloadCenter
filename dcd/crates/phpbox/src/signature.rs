//! The signature of an add-on: RSA with 1024 bits and PKCS#1 v1.5 padding,
//! over the SHA-1 of the archive written in hexadecimal digits, without the
//! `DigestInfo` that belongs around it. `ring` refuses both the form and keys
//! that small.
//!
//! The key comes with the package, so a signature that fits says only that the
//! file is as whoever packed it has made it. All of it is public: nothing here
//! has to take the same time for every input.
//!
//! Nothing of the padding is parsed. There is exactly one block that is right
//! for a message, and what comes out of the signature is compared with it.

use std::cmp::Ordering;

use dcd_compat::encoding::{base64, hex};
use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, SHA256, digest};

/// The length of a modulus and of a signature.
pub(crate) const LENGTH: usize = 128;
const LIMBS: usize = LENGTH / 8;

/// A number with 1024 bits, its lowest part first.
type Number = [u64; LIMBS];

/// The key in an add-on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PublicKey {
    modulus: Number,
    exponent: u32,
}

const INTEGER: u8 = 0x02;
const BIT_STRING: u8 = 0x03;
const SEQUENCE: u8 = 0x30;
/// `rsaEncryption` with its empty parameters.
const RSA: &[u8] = &[
    0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
];

impl PublicKey {
    /// Reads the PEM of a key in one of the two usual forms. `None` for
    /// anything else, another size of key included.
    pub(crate) fn from_pem(text: &[u8]) -> Option<PublicKey> {
        let text = std::str::from_utf8(text).ok()?;
        let (_, text) = text.split_once("-----BEGIN ")?;
        let (kind, text) = text.split_once("-----")?;
        let (body, _) = text.split_once(&format!("-----END {kind}-----"))?;
        let body: String = body.split_ascii_whitespace().collect();
        let der = base64(&body)?;
        match kind {
            "PUBLIC KEY" => PublicKey::from_spki(&der),
            "RSA PUBLIC KEY" => PublicKey::from_pkcs1(&der),
            _ => None,
        }
    }

    fn from_spki(der: &[u8]) -> Option<PublicKey> {
        let (outer, []) = take(der, SEQUENCE)? else {
            return None;
        };
        let (algorithm, rest) = take(outer, SEQUENCE)?;
        let (bits, []) = take(rest, BIT_STRING)? else {
            return None;
        };
        let (0, key) = bits.split_first()? else {
            return None;
        };
        (algorithm == RSA).then(|| PublicKey::from_pkcs1(key))?
    }

    fn from_pkcs1(der: &[u8]) -> Option<PublicKey> {
        let (numbers, []) = take(der, SEQUENCE)? else {
            return None;
        };
        let (modulus, rest) = positive(numbers)?;
        let (exponent, []) = positive(rest)? else {
            return None;
        };
        // All 1024 bits are used
        if modulus.len() != LENGTH || modulus[0] < 0x80 || exponent.len() > 4 {
            return None;
        }
        let exponent = exponent.iter().fold(0, |e, byte| e << 8 | u32::from(*byte));
        Some(PublicKey {
            modulus: number(modulus)?,
            exponent,
        })
    }

    /// The SHA-256 of the key in the form certificates have it, whichever form
    /// it came in.
    pub(crate) fn fingerprint(&self) -> String {
        let numbers = [
            integer(&bytes(&self.modulus)),
            integer(&self.exponent.to_be_bytes()),
        ];
        let key = tlv(SEQUENCE, &numbers.concat());
        let bits = tlv(BIT_STRING, &[&[0], key.as_slice()].concat());
        let spki = tlv(SEQUENCE, &[tlv(SEQUENCE, RSA), bits].concat());
        hex(digest(&SHA256, &spki).as_ref())
    }

    /// Whether this is the signature of an archive with this key. The packer
    /// signs the output of a program, with the line end that has; others leave
    /// it out.
    pub(crate) fn has_signed(&self, archive: &[u8], signature: &[u8]) -> bool {
        let Some(block) = self.open(signature) else {
            return false;
        };
        let message = hex(digest(&SHA1_FOR_LEGACY_USE_ONLY, archive).as_ref());
        [format!("{message}\n"), message]
            .iter()
            .any(|message| block == padded(message.as_bytes()))
    }

    /// What was signed, with its padding. `None` for what is no signature, and
    /// for keys nobody can have made: an even modulus has no odd factors, and
    /// an even exponent, or 1, does not belong to a private key.
    fn open(&self, signature: &[u8]) -> Option<[u8; LENGTH]> {
        let signature = number(signature)?;
        let good_exponent =
            self.exponent % 2 == 1 && self.exponent > 1 && self.exponent <= i32::MAX as u32;
        // The same signature must not have a second form
        if !good_exponent
            || self.modulus[0].is_multiple_of(2)
            || compare(&signature, &self.modulus) != Ordering::Less
        {
            return None;
        }
        let mut block = signature;
        for bit in (0..self.exponent.ilog2()).rev() {
            block = multiply(&block, &block, &self.modulus);
            if self.exponent >> bit & 1 == 1 {
                block = multiply(&block, &signature, &self.modulus);
            }
        }
        Some(bytes(&block))
    }
}

/// The one block that is right for a message.
fn padded(message: &[u8]) -> [u8; LENGTH] {
    let mut block = [0xff; LENGTH];
    block[0] = 0;
    block[1] = 1;
    let start = LENGTH - message.len();
    block[start - 1] = 0;
    block[start..].copy_from_slice(message);
    block
}

/// `a * b` modulo `modulus`, bit by bit; both are smaller than it. Slow, and
/// fast enough for the few steps a public exponent needs.
fn multiply(a: &Number, b: &Number, modulus: &Number) -> Number {
    let mut product = [0; LIMBS];
    for limb in a.iter().rev() {
        for bit in (0..64).rev() {
            let same = product;
            add(&mut product, &same, modulus);
            if limb >> bit & 1 == 1 {
                add(&mut product, b, modulus);
            }
        }
    }
    product
}

/// `a += b` modulo `modulus`; both are smaller than it.
fn add(a: &mut Number, b: &Number, modulus: &Number) {
    let mut carry = false;
    for (a, b) in a.iter_mut().zip(b) {
        (*a, carry) = a.carrying_add(*b, carry);
    }
    if carry || compare(a, modulus) != Ordering::Less {
        // What is borrowed at the end is the carry from above
        let mut borrow = false;
        for (a, m) in a.iter_mut().zip(modulus) {
            (*a, borrow) = a.borrowing_sub(*m, borrow);
        }
    }
}

fn compare(a: &Number, b: &Number) -> Ordering {
    a.iter().rev().cmp(b.iter().rev())
}

/// Exactly 128 bytes as a number.
fn number(bytes: &[u8]) -> Option<Number> {
    let bytes: &[u8; LENGTH] = bytes.try_into().ok()?;
    let (limbs, _) = bytes.as_chunks::<8>();
    let mut number = [0; LIMBS];
    for (limb, bytes) in number.iter_mut().rev().zip(limbs) {
        *limb = u64::from_be_bytes(*bytes);
    }
    Some(number)
}

fn bytes(number: &Number) -> [u8; LENGTH] {
    let mut out = [0; LENGTH];
    for (bytes, limb) in out.chunks_mut(8).zip(number.iter().rev()) {
        bytes.copy_from_slice(&limb.to_be_bytes());
    }
    out
}

/// Reads one element of DER with this tag: its content and what is behind it.
/// A length has only one form that is right.
fn take(der: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let (length, rest) = match der {
        [found, ..] if *found != tag => return None,
        [_, length @ 0..=0x7f, rest @ ..] => (usize::from(*length), rest),
        [_, 0x81, length @ 0x80..=0xff, rest @ ..] => (usize::from(*length), rest),
        [_, 0x82, high @ 1..=0xff, low, rest @ ..] => {
            (usize::from(u16::from_be_bytes([*high, *low])), rest)
        }
        _ => return None,
    };
    rest.split_at_checked(length)
}

/// A positive integer without the zero that keeps it positive.
fn positive(der: &[u8]) -> Option<(&[u8], &[u8])> {
    let (digits, rest) = take(der, INTEGER)?;
    match digits {
        [1..=0x7f, ..] => Some((digits, rest)),
        [0, 0x80..=0xff, ..] => Some((&digits[1..], rest)),
        _ => None,
    }
}

fn integer(digits: &[u8]) -> Vec<u8> {
    let start = digits.iter().position(|digit| *digit != 0);
    let digits = &digits[start.unwrap_or(digits.len())..];
    match digits {
        [0..=0x7f, ..] => tlv(INTEGER, digits),
        _ => tlv(INTEGER, &[&[0], digits].concat()),
    }
}

/// Writes an element of DER, of which none here has more than 255 bytes.
fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let length = content.len() as u8;
    let mut out = vec![tag];
    if length >= 0x80 {
        out.push(0x81);
    }
    out.push(length);
    out.extend_from_slice(content);
    out
}

#[cfg(test)]
#[path = "tests/signature.rs"]
mod tests;
