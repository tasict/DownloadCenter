//! What the engines trust, by the rules dc-dl 1.x had.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use super::pki::Scratch;
use crate::Roots;
use crate::bundle::Bundle;

/// A folder that goes with the test.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        // A name nobody else has
        let name = Scratch::new("");
        let folder = name.with_extension("d");
        fs::create_dir(&folder).unwrap();
        Folder(folder)
    }

    fn put(&self, name: &str, content: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, content).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn block(label: &str, content: &str) -> String {
    format!("-----BEGIN {label}-----\n{content}\n-----END {label}-----")
}

fn certificate(content: &str) -> String {
    block("CERTIFICATE", content)
}

fn bundle(file: Option<PathBuf>, folders: &[&Path], list: Option<&str>) -> (String, String) {
    let folders: Vec<_> = folders.iter().map(|f| f.as_os_str()).collect();
    let folders: OsString = folders.join(":".as_ref());
    let list = list.map(str::as_bytes);
    let bundle = Bundle::new(file, folders, Path::new("/package/list.pem"), list);
    let said = bundle.to_string();
    (String::from_utf8(bundle.pem).unwrap(), said)
}

#[test]
fn all_of_them_in_order() {
    let folder = Folder::new();
    // What is between the blocks stays, and a line end is added
    let system = format!("# mine\n{}", certificate("AAAA"));
    let file = folder.put("ca.crt", &system);
    let list = format!("## the list\n{}\n", certificate("BBBB"));
    folder.put("0000000b.0", &certificate("DDDD"));
    folder.put("0000000a.1", &certificate("CCCC"));
    // There already, only written in another way
    let spaced = certificate("AA AA").replace('\n', "\r\n");
    folder.put("0000000a.0", &spaced);
    let twice = [
        certificate("BBBB"),
        certificate("EEEE"),
        certificate("EE\nEE"),
    ];
    folder.put("0000000c.12", &twice.join("\n"));

    let (pem, said) = bundle(Some(file.clone()), &[&folder.0], Some(&list));
    let more = ["CCCC", "DDDD", "EEEE"].map(|c| certificate(c) + "\n");
    assert_eq!(pem, format!("{system}\n{list}{}", more.concat()));
    let (file, folder) = (file.display(), folder.0.display());
    assert_eq!(
        said,
        format!("{file} and /package/list.pem, 3 more from {folder}")
    );
}

#[test]
fn only_what_openssl_looks_at() {
    let folder = Folder::new();
    for name in [
        "ca.pem",
        "0000000a",
        "0000000a.",
        "0000000a.r0",
        "0000000a.0x",
        "0000000A.0",
        "0000000g.0",
        "000000a.0",
        "00000000a.0",
        ".0000000a.0",
    ] {
        folder.put(name, &certificate(&format!("no {name}")));
    }
    folder.put("11111111.0", &block("X509 CRL", "no"));
    folder.put("22222222.0", &block("TRUSTED CERTIFICATE", "yes"));
    // With what it is trusted for it is another one
    folder.put("22222222.1", &certificate("yes"));
    let limit = 1 << 20;
    let filled = |size: usize| {
        let block = certificate(&format!("filled {size}"));
        " ".repeat(size - block.len()) + &block
    };
    folder.put("33333333.0", &filled(limit));
    folder.put("33333333.1", &filled(limit + 1));
    fs::create_dir(folder.0.join("44444444.0")).unwrap();
    symlink("nowhere", folder.0.join("44444444.1")).unwrap();
    let elsewhere = Folder::new();
    let target = elsewhere.put("any name", &certificate("linked"));
    symlink(target, folder.0.join("44444444.2")).unwrap();
    // One that nobody opens: that would wait for a writer
    fifo(&folder.0.join("44444444.3"));

    let (pem, _) = bundle(None, &[&folder.0], None);
    let there = [
        block("TRUSTED CERTIFICATE", "yes"),
        certificate("yes"),
        certificate(&format!("filled {limit}")),
        certificate("linked"),
    ];
    assert_eq!(pem, there.map(|b| b + "\n").concat());
}

fn fifo(path: &Path) {
    let status = std::process::Command::new("mkfifo").arg(path).status();
    assert!(status.unwrap().success());
}

#[test]
fn broken_files() {
    let good = certificate("good");
    let longest = "x".repeat(64 - "-----BEGIN ".len());
    for (content, there) in [
        // Something else in front, also with a private key
        (format!("text\n{}\n{good}", block("KEY", "k")), true),
        (format!("{}{good}", block(&longest, "k")), true),
        (format!("{}{good}", block(&(longest + "x"), "k")), false),
        // The end belongs to another one
        (
            format!("-----BEGIN KEY-----\n-----END OTHER-----\n{good}"),
            false,
        ),
        (format!("-----BEGIN CERTIFICATE\n{good}"), false),
        ("-----BEGIN ".to_owned(), false),
        ("-----BEGIN CERTIFICATE-----\nno end".to_owned(), false),
        (String::new(), false),
    ] {
        let folder = Folder::new();
        folder.put("0000000a.0", &content);
        folder.put("0000000b.0", &certificate("next"));
        let (pem, _) = bundle(None, &[&folder.0], None);
        let next = certificate("next") + "\n";
        let good = format!("{good}\n");
        let expected = if there { good + &next } else { next };
        assert_eq!(pem, expected, "{content:?}");
    }
}

#[test]
fn what_is_missing() {
    let (one, other) = (Folder::new(), Folder::new());
    one.put("0000000b.0", &certificate("one"));
    other.put("0000000a.0", &certificate("other"));
    let gone = other.0.join("gone");
    // By folder first, and what is not there says nothing
    let folders: [&Path; 4] = [&one.0, "".as_ref(), &gone, &other.0];
    let (pem, said) = bundle(Some(gone.clone()), &folders, None);
    let both = ["one", "other"].map(|c| certificate(c) + "\n").concat();
    assert_eq!(pem, both);
    assert_eq!(
        said,
        format!(
            "{0}, 2 more from {1}:{0}:{2}; /package/list.pem cannot be read: \
             the system's certificate authorities only",
            gone.display(),
            one.0.display(),
            other.0.display()
        )
    );
    let list = certificate("list");
    let (pem, _) = bundle(None, &[&other.0], Some(&list));
    assert_eq!(pem, format!("{list}\n{}\n", certificate("other")));

    let (pem, said) = bundle(None, &[&gone], None);
    assert_eq!(pem, "");
    assert!(said.starts_with("no CA file of the system, 0 more from "));
}

/// With the files of this machine it has the list whole.
#[test]
fn the_real_one() {
    let list = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../shared/certs/cacert.pem");
    let Ok(content) = fs::read(&list) else {
        return;
    };
    let bundle = Roots::load(&list).bundle();
    assert!(bundle.pem.windows(content.len()).any(|w| w == content));
    println!("{bundle}, {} bytes", bundle.pem.len());
}
