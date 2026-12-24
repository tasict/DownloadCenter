#![allow(clippy::unwrap_used)]

use super::*;
use crate::tests::packages::{KEY, Key, OTHER_KEY};

const ARCHIVE: &[u8] = b"an archive";

/// The first key again in the other form.
const PKCS1: &str = "\
-----BEGIN RSA PUBLIC KEY-----
MIGJAoGBAO/k8xLWRy6oPE+55UipNd0xJjikFr7l6Vw+q9uCUwxaIy4N1d43bc4y
VRruO827ORZfyzcSvWfKpklUCKDjJ1lieCreKzw4r6LlfuNpGrvSBfblZqSwdvVp
XnXPS3oANcL4qQbwOEvPL6ISq9BwNMRHumcXvEraDA2yJDz7yShXAgMBAAE=
-----END RSA PUBLIC KEY-----
";

/// A key with the exponent 3, for which signatures can be made up when the
/// padding is not looked at closely.
const CUBE: &str = "\
-----BEGIN PUBLIC KEY-----
MIGdMA0GCSqGSIb3DQEBAQUAA4GLADCBhwKBgQC0tarYhTQspxnrLKzkHQUSh6zP
CmY0KNI5aLE0etDYxTtIW4w6tC5/Zc9r0FcdUBg4pfjsjAlYI5BFzdBvWkcaCyAR
fICEpv7WGeUAb2k36bhoxSv/LgZjszyCO3wH5NubxeeG6snj6Yrhuw0GbqTDqS9q
E7sy2e6EQs9iqzMEKQIBAw==
-----END PUBLIC KEY-----
";

/// What openssl has signed with [`KEY`], [`CUBE`] and [`OTHER_KEY`], with the
/// line end and without.
const KEY_SIGNATURES: [&str; 2] = [
    "eccf8071e02f4417c848cd70cdfb4abce20d78e3b9ed31de3ef7db029bfbe702\
        dd658a5a4e3d985c86808411f77c32bce240292aab9debb1e47dc02ebf4d0a79\
        c1a965b1004360fecb033f27b1519af94cda1e3d7d5a20340af47c7bf78be3fb\
        88df56f3206043d6f42389cca7d8de0bba41cc874994d0bd7e14286b026e4151",
    "1d19a09a272ed6599cf2612702c5ad02e21445d2f252863c66ae069434056a59\
        539a6f21a14d0b82e0830244ff60550f508e1ad8bbb2432579df510e07db164b\
        f1b8448c72b36c5d2f33aef2fbbdb26acd73d43f9e8e3f506f1951db9878a6df\
        eaa126ba069fbfb32999ec8757134b9734767c4bd8112d414e0605a2539ce203",
];
const CUBE_SIGNATURES: [&str; 2] = [
    "710566fc5fcec09da1f0fa983017a87873089fa796089b76f6bc66da54bb047c\
        0e844f83bb295a5e6d262769f94b1ccec44563c5e8df3cd4d1a65bd839cdbc3e\
        4172919d7c86afc36e468bcadd97a254f1f1fdac9725c7e7e33d8a72fa2b098e\
        02798047acbcd6b40bd1423621a963bfe860b7101272233ca3dd2cfd91092499",
    "a7d1994fb8f9b35e80a26d538a46cedef915fee64ce2efea4a26da384340a564\
        9eeb294dbe45225fb6afcc4c398bcf2a8a34d497a2d4045a95e24556b583aeca\
        d778c13860463b675efa0d9728d7177004e666f4e8d10bc4cd7a59d70470759a\
        e26da1b7a64fddeb7cc8ac2981817b19e2fa60f42ecb8aa80e74aa0b40669eb8",
];
const OTHER_SIGNATURE: &str = "130dccd2307d15899f6ff56ca3263158e6b297fc52a0cd52d1f56024fd9e0ddb\
        a39543da66dc679f00de9e1f668a9c55458d7fa2298760b2fc6569f5e8fbbb92\
        598c455fa49ab33eb3af42fa23a384ad5fa0ebef1c6addf2a6dfd54e38b57f89\
        f0b5c7517eb2d51d080e723791e4184806fed72e91d450204062d1edefb0611d";

fn unhex(text: &str) -> Vec<u8> {
    let digit = |at: usize| u8::from_str_radix(&text[at..at + 2], 16).unwrap();
    (0..text.len()).step_by(2).map(digit).collect()
}

fn key(pem: &str) -> PublicKey {
    PublicKey::from_pem(pem.as_bytes()).unwrap()
}

fn sum(archive: &[u8]) -> String {
    hex(digest(&SHA1_FOR_LEGACY_USE_ONLY, archive).as_ref())
}

#[test]
fn takes_what_openssl_has_signed() {
    for (pem, signatures) in [(KEY.public, KEY_SIGNATURES), (CUBE, CUBE_SIGNATURES)] {
        for signature in signatures {
            let signature = unhex(signature);
            assert!(key(pem).has_signed(ARCHIVE, &signature));
            assert!(!key(pem).has_signed(b"an Archive", &signature));
            assert!(!key(OTHER_KEY.public).has_signed(ARCHIVE, &signature));
            for bit in [0, 7, 500, 1023] {
                let mut changed = signature.clone();
                changed[bit / 8] ^= 1 << (bit % 8);
                assert!(!key(pem).has_signed(ARCHIVE, &changed), "bit {bit}");
            }
        }
    }
    let line = format!("{}\n", sum(ARCHIVE));
    assert_eq!(KEY.sign(line.as_bytes()), *unhex(KEY_SIGNATURES[0]));
}

/// The same key has the same fingerprint in both forms, which is the one
/// openssl gives.
#[test]
fn fingerprints() {
    let of = |pem| key(pem).fingerprint();
    let first = "3a8ab30b6d31bd93ed60a1ea65b28155be5fa42b4e09c707d37a90352c44cf91";
    assert_eq!(of(KEY.public), first);
    assert_eq!(of(PKCS1), first);
    assert_eq!(key(PKCS1), key(KEY.public));
    assert_eq!(
        of(CUBE),
        "5cc493137102ffd1707ce135f8a27e57194c09c5b95742ac707c9838ad575791"
    );
}

/// Blocks that verifiers have been known to take, signed with the real key so
/// that nothing but the check of the block can refuse them.
#[test]
fn only_one_block_is_right() {
    let sum = sum(ARCHIVE);
    let line = format!("{sum}\n");
    let line = line.as_bytes();
    let good = padded(line);
    let signed = |key: &Key, block| self::key(key.public).has_signed(ARCHIVE, &key.apply(block));
    assert!(signed(&KEY, good) && signed(&KEY, padded(sum.as_bytes())));

    let change = |at: usize, byte: u8| {
        let mut block = good;
        block[at] = byte;
        block
    };
    // The message, then whatever else fills the block
    let early = |padding: usize, message: &[u8], filling: u8| {
        let mut block = [filling; LENGTH];
        block[..2].copy_from_slice(&[0, 1]);
        block[2..2 + padding].fill(0xff);
        block[2 + padding] = 0;
        block[3 + padding..][..message.len()].copy_from_slice(message);
        block
    };
    let raw = unhex(&sum);
    let sha1 = unhex("3021300906052b0e03021a05000414");
    let longest = LENGTH - 3 - line.len();
    let bad = [
        ("for encryption", change(1, 2)),
        ("no block type", change(1, 0)),
        ("no zero in front", change(0, 1)),
        ("no separator", change(LENGTH - line.len() - 1, 0xff)),
        ("another separator", change(LENGTH - line.len() - 1, 1)),
        ("a zero in the padding", change(10, 0)),
        ("something in the padding", change(60, 0xfe)),
        (
            "garbage behind, eight bytes of padding",
            early(8, line, 0x5a),
        ),
        ("garbage behind, no padding", early(0, line, 0x5a)),
        ("zeros behind", early(8, line, 0)),
        ("one byte behind", early(longest - 1, line, b'\n')),
        ("nothing", padded(b"")),
        (
            "a hash with its algorithm",
            padded(&[&*sha1, &raw].concat()),
        ),
        ("text with its algorithm", padded(&[&*sha1, line].concat())),
        ("the bytes of the hash", padded(&raw)),
        ("large digits", padded(sum.to_uppercase().as_bytes())),
        ("another line end", padded(format!("{sum}\r\n").as_bytes())),
        ("two line ends", padded(format!("{sum}\n\n").as_bytes())),
        ("a digit less", padded(&line[1..])),
        ("the archive itself", padded(ARCHIVE)),
    ];
    for (what, block) in bad {
        assert!(!signed(&KEY, block), "{what}");
        // It did get as far as the block
        assert_eq!(key(KEY.public).open(&KEY.apply(block)), Some(block));
    }
}

/// With the exponent 3, a number whose cube ends in the right message can be
/// found without the private key.
#[test]
fn a_signature_made_up_for_a_small_exponent() {
    // Only odd numbers have such a root
    let archive = (0..).map(|n| format!("archive {n}"));
    let odd = |text: &String| sum(text.as_bytes()).as_bytes()[39] % 2 == 1;
    let archive = archive.into_iter().find(odd).unwrap();
    let mut end = [0; LENGTH];
    end[LENGTH - 40..].copy_from_slice(sum(archive.as_bytes()).as_bytes());
    let end = number(&end).unwrap();
    let end_bits = 41 * 8;

    let times = |a: &Number, b: &Number| {
        let mut product = [0u64; LIMBS];
        for (i, a) in a.iter().enumerate() {
            let mut carry = 0;
            for (j, b) in b.iter().enumerate().take(LIMBS - i) {
                (product[i + j], carry) = a.carrying_mul_add(*b, product[i + j], carry);
            }
        }
        product
    };
    let mut root = [0; LIMBS];
    for bit in 0..end_bits {
        let cube = times(&times(&root, &root), &root);
        root[bit / 64] |= ((cube[bit / 64] ^ end[bit / 64]) >> (bit % 64) & 1) << (bit % 64);
    }
    let made_up = bytes(&root);
    let block = key(CUBE).open(&made_up).unwrap();
    assert_eq!(
        block[LENGTH - 41..],
        bytes(&end)[LENGTH - 41..],
        "it ends well"
    );
    assert!(!key(CUBE).has_signed(archive.as_bytes(), &made_up));
}

#[test]
fn only_one_number_is_the_signature() {
    let key = key(OTHER_KEY.public);
    let signature = unhex(OTHER_SIGNATURE);
    assert!(key.has_signed(ARCHIVE, &signature));
    // The same modulo the modulus
    let mut second = number(&signature).unwrap();
    let mut carry = false;
    for (a, b) in second.iter_mut().zip(&key.modulus) {
        (*a, carry) = a.carrying_add(*b, carry);
    }
    assert!(!carry, "this signature has room for it");
    assert!(!key.has_signed(ARCHIVE, &bytes(&second)));
    assert_eq!(key.open(&bytes(&second)), None);

    let mut last = key.modulus;
    last[0] -= 1;
    let mut one = [0; LENGTH];
    one[LENGTH - 1] = 1;
    for special in [
        [0; LENGTH],
        one,
        bytes(&last),
        bytes(&key.modulus),
        [0xff; LENGTH],
    ] {
        assert!(!key.has_signed(ARCHIVE, &special));
    }
    for length in [0, 1, 64, 127] {
        assert!(!key.has_signed(ARCHIVE, &signature[..length]));
        assert!(!key.has_signed(ARCHIVE, &signature[LENGTH - length..]));
    }
    assert!(!key.has_signed(ARCHIVE, &[&*signature, &[0]].concat()));
    assert!(!key.has_signed(ARCHIVE, &[&[0], &*signature].concat()));
}

fn pem(kind: &str, der: &[u8]) -> String {
    let body = base64_of(der);
    format!("-----BEGIN {kind}-----\n{body}\n-----END {kind}-----\n")
}

fn base64_of(data: &[u8]) -> String {
    let digits = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for part in data.chunks(3) {
        let bits = part
            .iter()
            .fold(0, |bits, byte| bits << 8 | u32::from(*byte));
        let bits = bits << (8 * (3 - part.len()));
        for at in 0..4 {
            let digit = digits[(bits >> (18 - 6 * at) & 63) as usize];
            out.push(if at > part.len() {
                '='
            } else {
                char::from(digit)
            });
        }
    }
    out
}

fn pkcs1(modulus: &[u8], exponent: &[u8]) -> Vec<u8> {
    let numbers = [tlv(INTEGER, modulus), tlv(INTEGER, exponent)].concat();
    tlv(SEQUENCE, &numbers)
}

/// A key with which everybody can sign, or nobody can have signed.
#[test]
fn refuses_keys_that_prove_nothing() {
    let modulus = [&[0], bytes(&key(KEY.public).modulus).as_slice()].concat();
    let read = |modulus: &[u8], exponent: &[u8]| {
        PublicKey::from_pem(pem("RSA PUBLIC KEY", &pkcs1(modulus, exponent)).as_bytes())
    };
    let line = format!("{}\n", sum(ARCHIVE));
    let block = padded(line.as_bytes());
    // To the power of 1, the block is its own signature
    let one = read(&modulus, &[1]).unwrap();
    assert!(!one.has_signed(ARCHIVE, &block));
    // The square root of a block is easy to find when the modulus is a square
    for exponent in [&[2][..], &[1, 0, 0], &[0, 0x80, 0, 0, 1]] {
        assert_eq!(read(&modulus, exponent).unwrap().open(&block), None);
    }
    let mut even = modulus.clone();
    even[LENGTH] &= 0xfe;
    assert_eq!(read(&even, &[1, 0, 1]).unwrap().open(&block), None);

    let half = [&[0x40][..], &modulus[2..]].concat();
    let longer = [&[0], &modulus[1..], &[1]].concat();
    let bad: [(&str, &[u8], &[u8]); 9] = [
        ("no exponent", &modulus, &[0]),
        ("an empty exponent", &modulus, &[]),
        ("a negative exponent", &modulus, &[0x81]),
        ("a zero too many", &modulus, &[0, 3]),
        ("a large exponent", &modulus, &[1, 0, 0, 0, 1]),
        ("a negative modulus", &modulus[1..], &[1, 0, 1]),
        ("1023 bits", &half, &[1, 0, 1]),
        ("1032 bits", &longer, &[1, 0, 1]),
        ("no modulus", &[0], &[1, 0, 1]),
    ];
    for (what, modulus, exponent) in bad {
        assert_eq!(read(modulus, exponent), None, "{what}");
    }
}

#[test]
fn refuses_other_keys() {
    // 2048 bits, elliptic curves, 1016 bits: from openssl
    for pem in [
        "\
-----BEGIN PUBLIC KEY-----
MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAm+phU//gLA2pWWlSfaJE
x9Hgp7D9swra9bApkl1H7SSG8qbUAL5gsV1gzO86Cuiy4qQx+KK9VJ482bc8XcRs
n95k34aW3WvgO0eLG61rHDrHfVNlo5Y/OjwoEGEoOZugz0B1sHCHhUT5uzKPigFi
1u0JzXyPVgaGgYZfRsisGlCUZF6lklSagzaBbDDu9HBfTQT15Jzqd5s/eXuW6igC
1ddplg4glEL4+5KPcEKnurB2ghKnixFLo4D/zmod/3eRlRdcqvPJXBtl29WqUYz+
sjsUE/sSIhWTs+RuSn6im388oYmbvhfNKfRmT4sTWv5Ewm93y1NRLxgCf6sHRpR5
vQIDAQAB
-----END PUBLIC KEY-----
",
        "\
-----BEGIN PUBLIC KEY-----
MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEwrMijYr0pJzmZfWfoa2SPXY9QKZ8
2YVsiy1ppD513BsJHWpk0zTnErowqWpiXoxUGnqIbiIMPY8VEhfYF1rrfQ==
-----END PUBLIC KEY-----
",
        "\
-----BEGIN PUBLIC KEY-----
MIGeMA0GCSqGSIb3DQEBAQUAA4GMADCBiAKBgADfPYPFYoxXsI+oDULIdLwPV/uM
XM4ugHqZ09sxBSQCbxE07OzlN2xoTVFLrDf0BY72u3Z1X+SfwD2COU+AbNZDvNC8
q7go5I5b9qNSe3qeWvkTVkPrf4x+HpxLyBPseYIA9FCYig6NUth5IyTeCrSudMaf
o9FsmTfdcWV8WXm3AgMBAAE=
-----END PUBLIC KEY-----
",
    ] {
        assert_eq!(PublicKey::from_pem(pem.as_bytes()), None);
    }
    let good = PKCS1.replace("RSA PUBLIC KEY", "PUBLIC KEY");
    assert_eq!(PublicKey::from_pem(good.as_bytes()), None, "another form");
    for text in [
        "",
        "-----BEGIN ",
        "-----BEGIN PUBLIC KEY-----",
        "-----BEGIN PUBLIC KEY----------END PUBLIC KEY-----",
        "-----BEGIN PUBLIC KEY-----\n!!\n-----END PUBLIC KEY-----",
    ] {
        assert_eq!(PublicKey::from_pem(text.as_bytes()), None, "{text}");
    }
    let private = KEY.public.replace("PUBLIC", "PRIVATE");
    assert_eq!(PublicKey::from_pem(private.as_bytes()), None);
}

/// Every key has one encoding.
#[test]
fn refuses_loose_der() {
    let modulus = [&[0], bytes(&key(KEY.public).modulus).as_slice()].concat();
    let inner = pkcs1(&modulus, &[1, 0, 1]);
    let whole = |algorithm: &[u8], bits: &[u8]| {
        let parts = [tlv(SEQUENCE, algorithm), tlv(BIT_STRING, bits)].concat();
        tlv(SEQUENCE, &parts)
    };
    let read = |der: &[u8]| PublicKey::from_pem(pem("PUBLIC KEY", der).as_bytes());
    let bits = [&[0], &*inner].concat();
    let good = whole(RSA, &bits);
    assert_eq!(read(&good), Some(key(KEY.public)));

    assert_eq!(read(&[&*good, &[0]].concat()), None, "something behind");
    assert_eq!(
        read(&whole(RSA, &[&*bits, &[0]].concat())),
        None,
        "behind the key"
    );
    assert_eq!(
        read(&whole(RSA, &[&[1], &*inner].concat())),
        None,
        "unused bits"
    );
    assert_eq!(read(&whole(&RSA[..11], &bits)), None, "no parameters");
    let mut other = RSA.to_vec();
    other[10] = 7;
    assert_eq!(read(&whole(&other, &bits)), None, "another algorithm");
    let mut third = [
        tlv(INTEGER, &modulus),
        tlv(INTEGER, &[3]),
        tlv(INTEGER, &[3]),
    ]
    .concat();
    third = [&[0], &*tlv(SEQUENCE, &third)].concat();
    assert_eq!(read(&whole(RSA, &third)), None, "a third number");
    // 0x30 0x81 0x9f became one with a longer length, and one without
    assert_eq!(
        read(&[&[0x30, 0x82, 0], &good[2..]].concat()),
        None,
        "a long length"
    );
    assert_eq!(
        read(&[&[0x30, 0x80], &good[3..], &[0, 0]].concat()),
        None,
        "no length"
    );
    for end in 0..good.len() {
        assert_eq!(read(&good[..end]), None, "cut off at {end}");
    }
}
