//! What is decided before a sandbox is there.

use std::io;
use std::time::Duration;

use tokio::time::timeout;

use crate::config::{At, Failed, Step, USERS};
use crate::package::Format;
use crate::php::{Purpose, arguments};
use crate::sandbox::{memory, users};
use crate::slots::Slots;

const EVERY: [Step; 9] = [
    Step::Start,
    Step::Namespaces,
    Step::Root,
    Step::Plugin,
    Step::Network,
    Step::Limits,
    Step::User,
    Step::Filter,
    Step::Php,
];

#[test]
fn memory_of_a_plugin() {
    for (total, plugin) in [
        (Some(256), 256),
        (Some(502), 256),
        (Some(2_000), 500),
        (Some(32_000), 768),
        (None, 768),
    ] {
        assert_eq!(
            memory(total.map(|mib| mib << 20)),
            plugin << 20,
            "{total:?}"
        );
    }
}

#[test]
fn failures_arrive() {
    for step in EVERY {
        for error in [0, 1, 11, i32::MAX] {
            let failed = Err::<(), _>(io::Error::from_raw_os_error(error)).at(step);
            let message = failed.unwrap_err().message();
            // Before and after the door was handed over
            for sent in [message.to_vec(), [b"D", &message[..]].concat()] {
                let failed = Failed::read(&sent).unwrap();
                assert_eq!(
                    (failed.step, failed.error.raw_os_error()),
                    (step, Some(error))
                );
            }
        }
    }
    for nothing in [
        &b""[..],
        b"D",
        b"F",
        b"F\x09\0\0\0\0",
        b"F\0\0\0\0",
        b"DDF\0\0\0\0\0",
        b"F\0\0\0\0\0\0",
    ] {
        assert!(Failed::read(nothing).is_none(), "{nothing:?}");
    }
}

/// Everything PHP is told comes from here: no file of the NAS is read.
#[test]
fn the_command_line() {
    let plugin = arguments(Purpose::Plugin(Format::Addon), &["curl", "zlib"], true, 30);
    let setting = |arguments: &[String], name: &str| {
        let name = format!("{name}=");
        let found = arguments.iter().filter_map(|a| a.strip_prefix(&name));
        found.map(str::to_owned).collect::<Vec<_>>()
    };
    assert_eq!(plugin[0], "-n");
    assert_eq!(plugin[plugin.len() - 2..], ["-f", "/host/addon.php"]);
    assert_eq!(setting(&plugin, "extension"), ["curl", "zlib"]);
    assert_eq!(setting(&plugin, "open_basedir"), ["/plugin:/host:/tmp"]);
    assert_eq!(setting(&plugin, "memory_limit"), ["128M"]);
    assert_eq!(setting(&plugin, "max_execution_time"), ["25"]);
    assert_eq!(setting(&plugin, "curl.cainfo"), ["/host/cacert.pem"]);
    let options = &plugin[1..plugin.len() - 2];
    assert!(
        options
            .chunks(2)
            .all(|pair| pair[0] == "-d" && pair[1].contains('='))
    );

    let check = arguments(Purpose::Check, &["curl"], false, 30);
    assert_eq!(check.last().unwrap(), "/host/probe.php");
    assert_eq!(setting(&check, "curl.cainfo"), [""; 0]);
    // The check has all rules of a plugin, but for the call it makes itself
    let functions = |arguments| {
        let names = setting(arguments, "disable_functions").remove(0);
        names.split(',').map(str::to_owned).collect::<Vec<_>>()
    };
    let (mut plugins, checks) = (functions(&plugin), functions(&check));
    for name in [
        "exec",
        "proc_open",
        "ini_set",
        "putenv",
        "dl",
        "fsockopen",
        "posix_kill",
    ] {
        assert!(plugins.iter().any(|function| function == name), "{name}");
    }
    plugins.retain(|name| name != "posix_mkfifo");
    assert_eq!(plugins, checks);
}

#[tokio::test]
async fn places() {
    let slots = Slots::new(vec![59994, 59995]);
    let (one, two) = (slots.take().await, slots.take().await);
    assert_eq!((one.user, two.user), (59995, 59994));
    let soon = Duration::from_millis(20);
    assert!(timeout(soon, slots.take()).await.is_err());
    drop(one);
    // The user of the one that is gone, also after somebody gave up waiting
    let three = timeout(soon, slots.take()).await.unwrap();
    assert_eq!(three.user, 59995);
    assert!(timeout(soon, slots.take()).await.is_err());
}

/// An instance for development and the installed one never wait for each other,
/// and the launcher takes nobody else.
#[test]
fn users_of_two_instances() {
    assert_eq!(users(false, false), [59998, 59999]);
    assert_eq!(users(false, true), [59999]);
    assert_eq!(users(true, false), [59994, 59995]);
    assert_eq!(users(true, true), [59995]);
    for (development, low_memory) in [(false, false), (true, false)] {
        assert!(
            users(development, low_memory)
                .iter()
                .all(|user| USERS.contains(user))
        );
    }
}
