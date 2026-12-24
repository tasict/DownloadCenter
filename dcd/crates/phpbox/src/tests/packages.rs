//! Makes packages of plugins for tests, so that none is kept in the repository.
//! The tests of `search` read this file too.

use std::io::Write;

use dcd_compat::encoding::hex;
use flate2::Compression;
use flate2::write::GzEncoder;
use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};

pub const FILE: u8 = b'0';
pub const FOLDER: u8 = b'5';

/// An entry of an archive, with whatever name. The archive is made by hand
/// because a library that writes archives refuses the bad ones.
pub fn entry(name: &str, kind: u8, link: &str, body: &[u8]) -> Vec<u8> {
    let mut header = [0; 512];
    let mut put = |at: usize, text: &[u8]| header[at..at + text.len()].copy_from_slice(text);
    put(0, name.as_bytes());
    put(100, b"0000644\0");
    put(108, b"0000000\0");
    put(116, b"0000000\0");
    put(124, format!("{:011o} ", body.len()).as_bytes());
    put(136, b"00000000000 ");
    put(148, b"        ");
    put(156, &[kind]);
    put(157, link.as_bytes());
    put(257, b"ustar\x0000");
    let sum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
    header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    let mut entry = [&header, body].concat();
    entry.resize(entry.len().next_multiple_of(512), 0);
    entry
}

pub fn file(name: &str, body: &str) -> Vec<u8> {
    entry(name, FILE, "", body.as_bytes())
}

pub fn archive(entries: &[Vec<u8>]) -> Vec<u8> {
    let mut archive = entries.concat();
    archive.resize(archive.len() + 1024, 0);
    archive
}

pub fn gzip(data: &[u8]) -> Vec<u8> {
    let mut packed = GzEncoder::new(Vec::new(), Compression::default());
    packed.write_all(data).unwrap();
    packed.finish().unwrap()
}

/// A search module.
pub fn module(entries: &[Vec<u8>]) -> Vec<u8> {
    gzip(&archive(entries))
}

/// An add-on as its packer makes it: the public key goes into the archive, and
/// the signature behind it.
pub fn addon(entries: &[Vec<u8>], key: &Key) -> Vec<u8> {
    let entries = [entries, &[file("addon.key", key.public)]].concat();
    let archive = archive(&entries);
    let sum = hex(digest(&SHA1_FOR_LEGACY_USE_ONLY, &archive).as_ref());
    let signature = key.sign(format!("{sum}\n").as_bytes());
    [archive, signature.to_vec()].concat()
}

/// A pair of keys that openssl has made, for tests only.
pub struct Key {
    pub public: &'static str,
    modulus: &'static str,
    secret: &'static str,
}

pub const KEY: Key = Key {
    public: "\
-----BEGIN PUBLIC KEY-----
MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDv5PMS1kcuqDxPueVIqTXdMSY4
pBa+5elcPqvbglMMWiMuDdXeN23OMlUa7jvNuzkWX8s3Er1nyqZJVAig4ydZYngq
3is8OK+i5X7jaRq70gX25WaksHb1aV51z0t6ADXC+KkG8DhLzy+iEqvQcDTER7pn
F7xK2gwNsiQ8+8koVwIDAQAB
-----END PUBLIC KEY-----
",
    modulus: "efe4f312d6472ea83c4fb9e548a935dd312638a416bee5e95c3eabdb82530c5a\
        232e0dd5de376dce32551aee3bcdbb39165fcb3712bd67caa6495408a0e32759\
        62782ade2b3c38afa2e57ee3691abbd205f6e566a4b076f5695e75cf4b7a0035\
        c2f8a906f0384bcf2fa212abd07034c447ba6717bc4ada0c0db2243cfbc92857",
    secret: "d0962a247edc75dd2253d03764ee7c3f4fb5041ae90c23acbce0615e03fb620a\
        1dfcb55af85509ccf846b79bddb40cce9e7dbc9cae56b220aa65a803b8a0ca5c\
        66ef1152c34a29d91b7080e6aa18370f9ecd7814edd6e50b52dd3819f1aac1e1\
        ce798f2441675fe6ff09f4d099d75854881b0b80d403dc34508d8d271af6a001",
};

pub const OTHER_KEY: Key = Key {
    public: "\
-----BEGIN PUBLIC KEY-----
MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDraz1Ea9OYi/afewNJ+f1/njv+
zH42rFZKs+ZKA0oZVXaVQfgleVfI9JeMXH3L9FibjVLnsa5nm0qTG1lqP5fv7DFw
/LKhjURSOmILoT+3pkLa21X2XTMHQ8eqC/FN5VGtZToii3WgtryqZltLor6EQ7IC
8PR5/NGshMEwfu2EJwIDAQAB
-----END PUBLIC KEY-----
",
    modulus: "eb6b3d446bd3988bf69f7b0349f9fd7f9e3bfecc7e36ac564ab3e64a034a1955\
        769541f8257957c8f4978c5c7dcbf4589b8d52e7b1ae679b4a931b596a3f97ef\
        ec3170fcb2a18d44523a620ba13fb7a642dadb55f65d330743c7aa0bf14de551\
        ad653a228b75a0b6bcaa665b4ba2be8443b202f0f479fcd1ac84c1307eed8427",
    secret: "0a7d34b59fb845cbb6a95469c91a0259754b6706e578ba24fe1f15dba659ded7\
        17f97e7ef7ec7824d4010c97f262ebf826b61d43857f27ce9b7c0273f16ff3ec\
        fed010177a9c27b06e71c2421bcf95eb3fdffc68222db0cd92c029f7b450752d\
        951affb7b5266df96b302444a104b3faf66a7ddf885f878dda9abe01d605a001",
};

impl Key {
    /// Signs a short text the way it should be done.
    pub fn sign(&self, text: &[u8]) -> [u8; 128] {
        let mut block = [0xff; 128];
        block[..2].copy_from_slice(&[0, 1]);
        let start = 128 - text.len();
        block[start - 1] = 0;
        block[start..].copy_from_slice(text);
        self.apply(block)
    }

    /// Signs a whole block, whatever is in it.
    pub fn apply(&self, block: [u8; 128]) -> [u8; 128] {
        let modulus = number(self.modulus);
        let one = to_montgomery(limbs(&[0; 128], 1), &modulus);
        let base = to_montgomery(limbs(&block, 0), &modulus);
        let mut result = one;
        for limb in number(self.secret).iter().rev() {
            for bit in (0..32).rev() {
                result = montgomery(&result, &result, &modulus);
                if limb >> bit & 1 == 1 {
                    result = montgomery(&result, &base, &modulus);
                }
            }
        }
        let mut plain = [0; LIMBS];
        plain[0] = 1;
        let result = montgomery(&result, &plain, &modulus);
        let mut bytes = [0; 128];
        for (bytes, limb) in bytes.chunks_mut(4).zip(result.iter().rev()) {
            bytes.copy_from_slice(&limb.to_be_bytes());
        }
        bytes
    }
}

// Another way to calculate than the one under test

const LIMBS: usize = 32;
type Number = [u32; LIMBS];

fn number(hex: &str) -> Number {
    let digit = |at: usize| u8::from_str_radix(&hex[at * 2..at * 2 + 2], 16).unwrap();
    limbs(&std::array::from_fn(digit), 0)
}

fn limbs(bytes: &[u8; 128], add: u32) -> Number {
    let limb = |at: usize| u32::from_be_bytes(bytes[124 - at * 4..][..4].try_into().unwrap());
    let mut number: Number = std::array::from_fn(limb);
    number[0] += add;
    number
}

/// `a * 2^1024` modulo `modulus`.
fn to_montgomery(a: Number, modulus: &Number) -> Number {
    let mut result = reduced(a, false, modulus);
    for _ in 0..1024 {
        let high = result[LIMBS - 1] >> 31 == 1;
        let doubled =
            std::array::from_fn(|i| result[i] << 1 | if i == 0 { 0 } else { result[i - 1] >> 31 });
        result = reduced(doubled, high, modulus);
    }
    result
}

/// Takes the modulus away once when the number is not smaller than it.
fn reduced(number: Number, carry: bool, modulus: &Number) -> Number {
    if !carry && number.iter().rev().lt(modulus.iter().rev()) {
        return number;
    }
    let mut borrow = 0;
    std::array::from_fn(|i| {
        let limb = i64::from(number[i]) - i64::from(modulus[i]) + borrow;
        borrow = limb >> 32;
        limb as u32
    })
}

/// `a * b / 2^1024` modulo `modulus`.
fn montgomery(a: &Number, b: &Number, modulus: &Number) -> Number {
    // The inverse of an odd number modulo 2^32, by Newton's method
    let mut inverse = 1u32;
    for _ in 0..5 {
        let error = 2u32.wrapping_sub(modulus[0].wrapping_mul(inverse));
        inverse = inverse.wrapping_mul(error);
    }
    let mut sum = [0u64; LIMBS + 2];
    for a in a {
        let mut carry = 0;
        for (sum, b) in sum.iter_mut().zip(b) {
            carry += *sum + u64::from(*a) * u64::from(*b);
            *sum = carry & 0xffff_ffff;
            carry >>= 32;
        }
        carry += sum[LIMBS];
        sum[LIMBS] = carry & 0xffff_ffff;
        sum[LIMBS + 1] = carry >> 32;
        let factor = u64::from((sum[0] as u32).wrapping_mul(inverse.wrapping_neg()));
        let mut carry = (sum[0] + factor * u64::from(modulus[0])) >> 32;
        for i in 1..LIMBS {
            carry += sum[i] + factor * u64::from(modulus[i]);
            sum[i - 1] = carry & 0xffff_ffff;
            carry >>= 32;
        }
        carry += sum[LIMBS];
        sum[LIMBS - 1] = carry & 0xffff_ffff;
        sum[LIMBS] = sum[LIMBS + 1] + (carry >> 32);
    }
    let number = std::array::from_fn(|i| sum[i] as u32);
    reduced(number, sum[LIMBS] == 1, modulus)
}
