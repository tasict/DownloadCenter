//! Packages nobody meant to be read: damaged ones, and ones made to take long.

use std::time::{Duration, Instant};

use super::packages::{KEY, addon, archive, entry, file, gzip, module};
use crate::signature::PublicKey;
use crate::{MAX_SIZE, Package};

/// Numbers that look random and are the same in every run.
pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit.max(1) as u64) as usize
    }
}

/// Changes, removes, repeats and inserts a few bytes.
pub fn damage(random: &mut Random, data: &mut Vec<u8>) {
    for _ in 0..=random.below(4) {
        let at = random.below(data.len());
        match random.below(6) {
            0 if !data.is_empty() => data[at] ^= 1 << random.below(8),
            1 if !data.is_empty() => data[at] = random.next() as u8,
            2 => data.truncate(at),
            3 => data.insert(at, random.next() as u8),
            4 => {
                let end = (at + random.below(600)).min(data.len());
                let part = data[at..end].to_vec();
                data.splice(at..at, part);
            }
            _ => {
                let end = (at + random.below(600)).min(data.len());
                data.drain(at..end);
            }
        }
    }
}

const INFO: &str = r#"{"name":"a","type":"search","module":"s.php","class":"A","version":1,
    "accountsupport":"yes","description":"x"}"#;
const ABOUT: &str = r#"{"name":"a","class":"A","addon":"s.php","version":123,"hosts":["a.test"],
    "interface":["ISearch"],"description":{"ENG":"x"}}"#;

#[test]
fn damaged_packages() {
    let long = [
        entry("l", b'L', "", b"some/long/name\0"),
        entry("x", b'x', "", b"14 path=a/b/c\n"),
    ];
    let module_archive =
        archive(&[&[file("INFO", INFO), file("s.php", "<?php")], &long[..]].concat());
    let addon = addon(&[file("addon.json", ABOUT), file("s.php", "<?php")], &KEY);
    let started = Instant::now();
    let mut random = Random(0x5ea2c4);
    let mut read = 0;
    for round in 0..6000 {
        let (name, data) = match round % 3 {
            // Damage to the archive would hardly get through the checksum of
            // the compressed file
            0 => {
                let mut data = module_archive.clone();
                damage(&mut random, &mut data);
                ("x.dlm", gzip(&data))
            }
            1 => {
                let mut data = module(&[file("INFO", INFO), file("s.php", "<?php")]);
                damage(&mut random, &mut data);
                ("x.dlm", data)
            }
            _ => {
                let mut data = addon.clone();
                damage(&mut random, &mut data);
                ("x.addon", data)
            }
        };
        if let Ok(package) = Package::read(name, &data) {
            read += 1;
            assert_eq!(package.name, "a");
        }
    }
    assert!(read > 0, "some damage does no harm");
    assert!(started.elapsed() < Duration::from_secs(30));
}

/// Metadata behind a signature that fits, and keys.
#[test]
fn damaged_metadata_and_keys() {
    let mut random = Random(77);
    for _ in 0..3000 {
        let mut info = INFO.as_bytes().to_vec();
        damage(&mut random, &mut info);
        let info = entry("INFO", b'0', "", &info);
        let _ = Package::read("x.dlm", &gzip(&archive(&[info, file("s.php", "")])));
        let mut key = KEY.public.as_bytes().to_vec();
        damage(&mut random, &mut key);
        if let Some(key) = PublicKey::from_pem(&key) {
            assert!(!key.has_signed(b"nothing", &[1; 128]));
            assert_eq!(key.fingerprint().len(), 64);
        }
    }
}

/// The most that fits into a package, made to be slow to read.
#[test]
fn takes_no_longer_for_bad_packages() {
    let limit = Duration::from_secs(10);
    let time = |what: &str, data: &[u8]| {
        assert!(data.len() <= MAX_SIZE, "{what}: {}", data.len());
        let started = Instant::now();
        let result = Package::read("x.dlm", data);
        let took = started.elapsed();
        assert!(took < limit, "{what}: {took:?}");
        result.is_ok()
    };
    let size = 7 << 20;
    let long_name = "a/".repeat(size / 2);
    time(
        "a long name",
        &module(&[entry("l", b'L', "", long_name.as_bytes()), file("x", "")]),
    );
    let records = "11 path=ab\n".repeat(size / 11);
    time(
        "many records",
        &module(&[entry("l", b'x', "", records.as_bytes()), file("x", "")]),
    );
    let lengths = "9".repeat(size);
    time(
        "a long length",
        &module(&[entry("l", b'x', "", lengths.as_bytes()), file("x", "")]),
    );
    time("many blocks of zeros", &gzip(&vec![0; size]));

    let with = |info: &str| module(&[file("INFO", info), file("s.php", "")]);
    let fields = format!("{{{}", r#""name":"b","#.repeat(size / 12));
    assert!(time(
        "many fields",
        &with(&format!("{fields}{}", INFO.trim_start_matches('{')))
    ));
    time("deep", &with(&format!("{{\"name\":{}", "[".repeat(size))));
    time(
        "a long number",
        &with(&format!("{{\"name\":{}}}", "9".repeat(size))),
    );
    time("spaces", &with(&format!("{}{INFO}", " ".repeat(size))));

    let key = |text: &str| {
        let started = Instant::now();
        assert_eq!(PublicKey::from_pem(text.as_bytes()), None);
        assert!(started.elapsed() < limit);
    };
    key(&"-----BEGIN PUBLIC KEY-----".repeat(size / 26));
    key(&format!("-----BEGIN {}", "A".repeat(size)));
    key(&format!(
        "-----BEGIN PUBLIC KEY-----{}-----END PUBLIC KEY-----",
        "MIGf".repeat(size / 4)
    ));
}
