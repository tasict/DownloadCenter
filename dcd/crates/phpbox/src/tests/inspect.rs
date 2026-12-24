//! The kernel's words about a sandbox that is right, and about ones that are
//! not: each difference has to be noticed.

use std::path::PathBuf;

use crate::config::Config;
use crate::inspect::{limits, mounts, status};
use crate::layout::Shown;

const STATUS: &str = "\
Name:\tphp
Umask:\t0022
State:\tS (sleeping)
Uid:\t59995\t59995\t59995\t59995
Gid:\t59995\t59995\t59995\t59995
FDSize:\t64
Groups:\t
NStgid:\t4557\t1
CapInh:\t0000000000000000
CapPrm:\t0000000000000000
CapEff:\t0000000000000000
CapBnd:\t0000000000000000
CapAmb:\t0000000000000000
NoNewPrivs:\t1
Seccomp:\t2
";

const LIMITS: &str = "\
Limit                     Soft Limit           Hard Limit           Units
Max cpu time              30                   32                   seconds
Max file size             16777216             16777216             bytes
Max data size             unlimited            unlimited            bytes
Max core file size        0                    0                    bytes
Max processes             1                    1                    processes
Max open files            64                   64                   files
Max address space         805306368            805306368            bytes
";

const MOUNTS: &str = "\
800 799 0:90 / / ro,nosuid,nodev,noexec,relatime - tmpfs none ro,size=32768k
801 800 0:20 /php /php/php ro,nosuid,nodev,relatime - ext4 /dev/sda ro
802 800 0:20 /certs /etc/ssl/certs ro,nosuid,nodev,noexec,relatime - ext4 /dev/sda ro
803 800 0:5 /null /dev/null ro,nosuid,noexec,relatime - devtmpfs devtmpfs rw
804 800 0:5 /zero /dev/zero ro,nosuid,noexec,relatime - devtmpfs devtmpfs rw
805 800 0:5 /urandom /dev/urandom ro,nosuid,noexec,relatime - devtmpfs devtmpfs rw
806 800 0:21 /ca /host/cacert.pem ro,nosuid,nodev,noexec,relatime - ext4 /dev/sdb ro
807 800 0:91 / /tmp rw,nosuid,nodev,noexec,relatime - tmpfs none rw,size=16384k
";

fn config() -> Config {
    let shown = |at: &str, program| Shown {
        from: at.into(),
        at: at.into(),
        program,
    };
    Config {
        root: PathBuf::from("/data/phpbox/root"),
        shown: vec![shown("/php/php", true), shown("/etc/ssl/certs", false)],
        plugin: None,
        authorities: Some("/data/phpbox/cacert.pem".into()),
        arguments: Vec::new(),
        user: 59995,
        memory: 768 << 20,
        seconds: 30,
    }
}

/// The text with one thing changed, which has to be there.
fn but(text: &str, from: &str, to: &str) -> String {
    assert!(text.contains(from), "{from}");
    text.replacen(from, to, 1)
}

#[test]
fn the_process() {
    assert_eq!(status(STATUS, 59995), Ok(()));
    // Linux before 4.10
    assert_eq!(status(&but(STATUS, "NoNewPrivs:\t1\n", ""), 59995), Ok(()));
    assert_eq!(status(STATUS, 59994), Err("user"));
    for (from, to, flaw) in [
        ("Uid:\t59995", "Uid:\t0", "user"),
        ("\t59995\nGid", "\t0\nGid", "user"),
        ("Gid:\t59995", "Gid:\t100", "user"),
        ("Groups:\t", "Groups:\t0 ", "groups"),
        ("CapInh:\t0", "CapInh:\t8", "capabilities"),
        ("CapPrm:\t0", "CapPrm:\t8", "capabilities"),
        ("CapEff:\t0", "CapEff:\t8", "capabilities"),
        ("CapBnd:\t0", "CapBnd:\t8", "capabilities"),
        ("CapBnd:", "Other:", "capabilities"),
        ("NoNewPrivs:\t1", "NoNewPrivs:\t0", "privileges"),
        ("Seccomp:\t2", "Seccomp:\t0", "filter"),
        ("Seccomp:\t2", "Seccomp:\t1", "filter"),
        ("Seccomp:\t2\n", "", "filter"),
    ] {
        assert_eq!(status(&but(STATUS, from, to), 59995), Err(flaw), "{to}");
    }
    assert_eq!(status("", 59995), Err("user"));
}

#[test]
fn its_limits() {
    let config = config();
    assert_eq!(limits(LIMITS, &config), Ok(()));
    for (from, to) in [
        (
            "Max address space         805306368",
            "Max address space         unlimited",
        ),
        ("805306368            bytes", "unlimited            bytes"),
        ("805306368", "4294967296"),
        (
            "Max processes             1",
            "Max processes             64",
        ),
        (
            "Max open files            64",
            "Max open files            1024",
        ),
        ("16777216", "unlimited"),
        ("Max core file size        0", "Max core file size        9"),
        ("30  ", "31  "),
        ("32  ", "unlimited"),
        ("Max processes", "Max others"),
    ] {
        assert_eq!(
            limits(&but(LIMITS, from, to), &config),
            Err("limits"),
            "{to}"
        );
    }
    assert_eq!(limits("", &config), Err("limits"));
}

#[test]
fn its_mounts() {
    let config = config();
    assert_eq!(mounts(MOUNTS, &config), Ok(()));
    for (from, to) in [
        // Something more
        (
            "807 800",
            "808 800 0:9 / /share rw,nosuid,nodev,noexec - ext4 x rw\n807 800",
        ),
        (
            "807 800",
            "808 800 0:9 / /proc rw,nosuid,nodev,noexec - proc proc rw\n807 800",
        ),
        (
            "807 800",
            "808 800 0:9 / /php/php ro,nosuid,nodev - ext4 x rw\n807 800",
        ),
        // Something less
        (
            "802 800 0:20 /certs /etc/ssl/certs ro,nosuid,nodev,noexec,relatime - ext4 /dev/sda ro\n",
            "",
        ),
        // Somewhere else
        ("/php/php ro", "/php/other ro"),
        ("/ / ro,", "/ / rw,"),
        ("/php/php ro,", "/php/php rw,"),
        ("/php/php ro,nosuid,", "/php/php ro,"),
        ("/php/php ro,nosuid,nodev,", "/php/php ro,nosuid,"),
        (
            "/etc/ssl/certs ro,nosuid,nodev,noexec,",
            "/etc/ssl/certs ro,nosuid,nodev,",
        ),
        ("/tmp rw,nosuid,nodev,noexec,", "/tmp rw,nosuid,nodev,"),
        ("/ / ro,nosuid,nodev,noexec,", "/ / ro,nosuid,nodev,"),
        ("/dev/zero ro,nosuid,noexec,", "/dev/zero ro,nosuid,"),
        ("807 800 0:91 / /tmp rw", "807"),
    ] {
        assert_eq!(
            mounts(&but(MOUNTS, from, to), &config),
            Err("mounts"),
            "{to}"
        );
    }
    assert_eq!(mounts("", &config), Err("mounts"));
}
