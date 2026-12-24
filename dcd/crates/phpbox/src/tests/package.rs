use std::os::unix::fs::PermissionsExt;

use serde_json::{Value, json};

use super::Folder;
use super::packages::{FILE, FOLDER, KEY, OTHER_KEY, addon, archive, entry, file, gzip, module};
use crate::archive::MAX_UNPACKED;
use crate::{Format, MAX_SIZE, Package, PackageError};

fn info() -> Value {
    json!({
        "name": "testsearch", "displayname": "Test search",
        "description": "A module for tests", "version": "1.0", "site": "http://search.test/",
        "module": "search.php", "type": "search", "class": "DcTestSearch",
        "accountsupport": true,
    })
}

fn about() -> Value {
    json!({
        "name": "Test add-on", "author": "Tests", "website": "http://search.test/",
        "class": "DcTestAddon", "addon": "main.php", "hosts": ["search.test"],
        "domain": "search.test", "version": 123,
        "interface": ["ISearch", "IVerify", "IDownload"],
        "description": {"ENG": "An add-on\u{1b}\u{9b} for tests", "TCH": "測試用"},
    })
}

fn module_with(info: &Value, more: &[Vec<u8>]) -> Result<Package, PackageError> {
    let entries = [file("INFO", &info.to_string()), file("search.php", "<?php")];
    Package::read("x.dlm", &module(&[&entries, more].concat()))
}

fn addon_with(about: &Value) -> Result<Package, PackageError> {
    let entries = [
        file("addon.json", &about.to_string()),
        file("main.php", "<?php"),
    ];
    Package::read("x.addon", &addon(&entries, &KEY))
}

/// With one field changed, or taken out when it is `null`.
fn changed(mut object: Value, field: &str, value: Value) -> Value {
    object[field] = value;
    object
}

#[test]
fn a_search_module() {
    let entries = [
        file("INFO", &info().to_string()),
        file("./search.php", "<?php"),
    ];
    let package = Package::read("test.dlm", &module(&entries)).unwrap();
    assert_eq!(package.format, Format::Dlm);
    assert_eq!(package.name, "testsearch");
    assert_eq!(package.display_name, "Test search");
    assert_eq!(package.description, "A module for tests");
    assert_eq!(package.version, "1.0");
    assert_eq!(package.site, "http://search.test/");
    assert_eq!(package.entry, "search.php");
    assert_eq!(package.class, "DcTestSearch");
    assert!(package.account);
    assert_eq!((package.hosts.len(), &*package.key_fingerprint), (0, ""));
    assert_eq!(package.sha256.len(), 64);

    // What must be there is there, and no more
    let least = json!({"name": 7, "type": "search", "module": "search.php", "class": "\\A\\b1"});
    let package = module_with(&least, &[]).unwrap();
    assert_eq!((&*package.name, &*package.version), ("7", ""));
    assert_eq!(package.class, "\\A\\b1");
    assert!(!package.account);
}

/// The packers of modules mix up types.
#[test]
fn a_careless_info() {
    for (value, expected) in [
        (json!(true), true),
        (json!(" Yes "), true),
        (json!("1"), true),
        (json!("TRUE"), true),
        (json!(2), true),
        (json!(0), false),
        (json!("no"), false),
        (json!(null), false),
        (json!([]), false),
    ] {
        let package = module_with(&changed(info(), "accountsupport", value.clone()), &[]);
        assert_eq!(package.unwrap().account, expected, "{value}");
    }
    let version = |value| {
        module_with(&changed(info(), "version", value), &[])
            .unwrap()
            .version
    };
    assert_eq!(version(json!(1.5)), "1.5");
    assert_eq!(version(json!(" 2 ")), "2");
    assert_eq!(version(json!(null)), "");
    // A byte order mark, and a field twice
    let text = info()
        .to_string()
        .replacen('{', "\u{feff}{\"name\":\"first\",", 1);
    let entries = [file("INFO", &text), file("search.php", "")];
    let package = Package::read("x.dlm", &module(&entries)).unwrap();
    assert_eq!(package.name, "testsearch");
}

#[test]
fn modules_that_are_refused() {
    use PackageError::{Field, Missing, OnlySearch};
    let missing = |name: &str| Missing(name.to_owned());
    for (field, value, error) in [
        ("type", json!("host"), OnlySearch),
        ("type", json!(null), missing("type")),
        ("name", json!(null), missing("name")),
        ("name", json!(""), Field("name")),
        ("name", json!("x".repeat(101)), Field("name")),
        ("name", json!("a\nb"), Field("name")),
        ("name", json!(["a"]), Field("name")),
        ("description", json!("x".repeat(1001)), Field("description")),
        ("site", json!({}), Field("site")),
        ("module", json!("other.php"), missing("other.php")),
        ("module", json!("../search.php"), Field("module")),
        ("module", json!("/etc/passwd"), Field("module")),
        ("class", json!("a b"), Field("class")),
        ("class", json!("1a"), Field("class")),
        ("class", json!("a\\"), Field("class")),
        ("class", json!("a;phpinfo()"), Field("class")),
        ("class", json!("\\"), Field("class")),
    ] {
        let result = module_with(&changed(info(), field, value.clone()), &[]);
        assert_eq!(result, Err(error), "{field}: {value}");
    }
    let read = |entries: &[Vec<u8>]| Package::read("x.dlm", &module(entries));
    let php = file("search.php", "<?php");
    assert_eq!(read(std::slice::from_ref(&php)), Err(missing("INFO")));
    assert_eq!(read(&[file("INFO", "{"), php.clone()]), Err(Field("INFO")));
    assert_eq!(read(&[file("INFO", "[]"), php.clone()]), Err(Field("INFO")));
    assert_eq!(read(&[file("INFO", "null"), php]), Err(Field("INFO")));
    let whole = module(&[file("INFO", &info().to_string()), file("search.php", "")]);
    assert_eq!(Package::read("x.HOST", &whole), Err(OnlySearch));
}

/// A PAX header with one record, which counts for the next entry.
fn pax(key: &str, value: &str) -> Vec<u8> {
    let rest = format!(" {key}={value}\n");
    let mut length = rest.len() + 1;
    while length != rest.len() + length.to_string().len() {
        length = rest.len() + length.to_string().len();
    }
    entry("pax", b'x', "", format!("{length}{rest}").as_bytes())
}

#[test]
fn only_files_and_folders_with_plain_names() {
    let link = |kind, name: &str, to: &str| entry(name, kind, to, b"");
    for (what, more) in [
        ("a symbolic link", vec![link(b'2', "cfg", "/etc/config")]),
        ("a hard link", vec![link(b'1', "h", "search.php")]),
        ("a character device", vec![link(b'3', "d", "")]),
        ("a block device", vec![link(b'4', "d", "")]),
        ("a pipe", vec![link(b'6', "f", "")]),
        ("a contiguous file", vec![link(b'7', "c", "")]),
        ("an unknown kind", vec![link(b'V', "v", "")]),
        ("a header for all", vec![entry("g", b'g', "", b"")]),
        ("a parent", vec![file("../evil.php", "x")]),
        ("a parent within", vec![file("a/../../evil", "x")]),
        ("this folder within", vec![file("a/./b", "x")]),
        ("an absolute name", vec![file("/etc/cron.d/x", "x")]),
        ("absolute after all", vec![file(".//etc/cron.d/x", "x")]),
        ("two slashes", vec![file("a//b", "x")]),
        ("this folder", vec![entry("./", FOLDER, "", b"")]),
        ("no name", vec![file("", "x")]),
        ("a line end", vec![file("a\nb", "x")]),
        ("a quote", vec![file("a'b", "x")]),
        ("a variable", vec![file("$a", "x")]),
        ("a letter with an accent", vec![file("é", "x")]),
        ("the same name", vec![file("./search.php", "y")]),
        (
            "a file and a folder",
            vec![entry("search.php", FOLDER, "", b"")],
        ),
        ("a file below a file", vec![file("search.php/x", "y")]),
        (
            "a file below a file, the other way round",
            vec![file("lib/a/b", "y"), file("lib", "y")],
        ),
        (
            "a long name",
            vec![entry("l", b'L', "", b"../evil\0"), file("good", "x")],
        ),
        (
            "a long name in PAX",
            vec![pax("path", "../evil"), file("good", "x")],
        ),
        (
            "a file with holes in PAX",
            vec![pax("GNU.sparse.size", "9999999999"), file("good", "x")],
        ),
        (
            "too long a name",
            vec![
                entry("l", b'L', "", "a/".repeat(129).as_bytes()),
                file("good", "x"),
            ],
        ),
        (
            "too long a part",
            vec![pax("path", &"a".repeat(101)), file("good", "x")],
        ),
    ] {
        assert_eq!(
            module_with(&info(), &more),
            Err(PackageError::Unsafe),
            "{what}"
        );
    }

    // One that says it is a file with holes, in an archive that has none
    let holes = module_with(&info(), &[link(b'S', "s", "")]);
    assert_eq!(holes, Err(PackageError::NotPlugin));

    let long = format!("{}/{}", "a".repeat(100), "b".repeat(100));
    let more = [
        entry("lib/", FOLDER, "", b""),
        file("lib/x (1) [a]+@_-.php", "x"),
        // A folder in archives from before there was a kind for it
        entry("old/", 0, "", b""),
        entry("plain", 0, "", b"x"),
        pax("path", &long),
        file("good", "x"),
    ];
    assert!(module_with(&info(), &more).is_ok());
}

#[test]
fn limits() {
    use PackageError::{NotPlugin, TooLarge, TooLargeUnpacked, TooManyFiles};
    let many = |count| Vec::from_iter((0..count).map(|n| file(&format!("f{n}"), "x")));
    assert!(module_with(&info(), &many(62)).is_ok());
    assert_eq!(module_with(&info(), &many(63)), Err(TooManyFiles));

    let zeros = |length: u64| entry("zeros", FILE, "", &vec![0; length as usize]);
    let rest = info().to_string().len() as u64 + 5;
    assert!(module_with(&info(), &[zeros(MAX_UNPACKED - rest)]).is_ok());
    let error = module_with(&info(), &[zeros(MAX_UNPACKED - rest + 1)]);
    assert_eq!(error, Err(TooLargeUnpacked));

    let size = MAX_SIZE + 1;
    assert_eq!(Package::read("x.dlm", &vec![0; size]), Err(TooLarge));
    for data in [
        &b""[..],
        b"\x1f\x8b",
        b"not a package",
        b"\x1f\x8bnot a package",
    ] {
        assert_eq!(Package::read("x.dlm", data), Err(NotPlugin));
    }
    assert_eq!(Package::read("x.addon", &[b'x'; 2000]), Err(NotPlugin));

    // A size that is not there, and one that lies
    let mut short = archive(&[file("INFO", "x")]);
    short.truncate(600);
    assert_eq!(Package::read("x.dlm", &gzip(&short)), Err(NotPlugin));
    let more = [pax("size", "9999999999999"), file("good", "x")];
    assert_eq!(module_with(&info(), &more), Err(TooLargeUnpacked));
    // What unpacks to more than there is room for ends in the middle
    let bomb = gzip(&vec![0; 64 << 20]);
    assert_eq!(
        Package::read("x.dlm", &bomb),
        Err(PackageError::Missing("INFO".into()))
    );
    let bomb = [archive(&[file("x", "")])[..512].to_vec(), vec![1; 32 << 20]].concat();
    assert_eq!(Package::read("x.dlm", &gzip(&bomb)), Err(NotPlugin));
}

#[test]
fn an_addon() {
    let package = addon_with(&about()).unwrap();
    assert_eq!(package.format, Format::Addon);
    assert_eq!(package.name, "Test add-on");
    assert_eq!(package.version, "1.23");
    assert_eq!(package.entry, "main.php");
    assert_eq!(package.class, "DcTestAddon");
    assert_eq!(package.description, "An add-on for tests");
    assert_eq!(package.site, "http://search.test/");
    assert_eq!(package.hosts, ["search.test"]);
    assert_eq!(package.key_fingerprint.len(), 64);
    assert!(package.account);

    let hosts = |value| addon_with(&changed(about(), "hosts", value)).unwrap().hosts;
    assert_eq!(hosts(json!("a.test, b.test ,,")), ["a.test", "b.test"]);
    assert_eq!(hosts(json!(["a.test", null, " "])), ["a.test"]);
    assert_eq!(hosts(json!(null)), [""; 0]);
    let versions = [(100, "1.00"), (105, "1.05"), (999_999, "9999.99")];
    for (number, version) in versions {
        let package = addon_with(&changed(about(), "version", json!(number)));
        assert_eq!(package.unwrap().version, version);
    }
    let simple = addon_with(&changed(about(), "interface", json!("ISearch"))).unwrap();
    assert!(!simple.account);
}

#[test]
fn addons_that_are_refused() {
    use PackageError::{Damaged, Field, Missing, NoSearch};
    let missing = |name: &str| Missing(name.to_owned());
    for (field, value, error) in [
        ("interface", json!(["IVerify"]), NoSearch),
        ("interface", json!(null), NoSearch),
        (
            "interface",
            json!(["ISearch", "IShell"]),
            Field("interface"),
        ),
        ("interface", json!([1]), Field("interface")),
        ("description", json!({"GER": "x"}), Field("description")),
        ("description", json!({"ENG": 1}), Field("description")),
        (
            "description",
            json!({"ENG": "x", "ENGLISH_UK": "x"}),
            Field("description"),
        ),
        (
            "description",
            json!({"ENG": "x".repeat(1001)}),
            Field("description"),
        ),
        ("description", json!("x"), Field("description")),
        ("version", json!(99), Field("version")),
        ("version", json!(1_000_000), Field("version")),
        ("version", json!("1.0"), Field("version")),
        ("version", json!(null), missing("version")),
        ("addon", json!("other.php"), missing("other.php")),
        ("addon", json!("../main.php"), Field("addon")),
        ("hosts", json!(vec!["a"; 51]), Field("hosts")),
        ("hosts", json!(["a".repeat(256)]), Field("hosts")),
        ("hosts", json!(7), Field("hosts")),
        ("class", json!("a-b"), Field("class")),
        ("author", json!("x".repeat(101)), Field("author")),
        ("domain", json!([]), Field("domain")),
    ] {
        let result = addon_with(&changed(about(), field, value.clone()));
        assert_eq!(result, Err(error), "{field}: {value}");
    }
    let mut none = about();
    none.as_object_mut().unwrap().remove("description");
    assert_eq!(addon_with(&none), Err(missing("description")));

    let entries = [
        file("addon.json", &about().to_string()),
        file("main.php", "<?php"),
    ];
    let whole = addon(&entries, &KEY);
    let read = |data: &[u8]| Package::read("x.addon", data);
    assert!(read(&whole).is_ok());
    let at = |text: &[u8]| {
        whole
            .windows(text.len())
            .position(|part| part == text)
            .unwrap()
    };
    // In a file, in the padding behind a file, in the blocks that end the
    // archive, and in the signature
    let end = whole.len();
    for at in [at(b"<?php") + 1, at(b"<?php") + 100, end - 200, end - 1] {
        let mut changed = whole.clone();
        changed[at] ^= 1;
        assert_eq!(read(&changed), Err(Damaged), "byte {at}");
    }
    // Something more, put before the signature
    let (archive, signature) = whole.split_last_chunk::<128>().unwrap();
    assert_eq!(
        read(&[archive, &[0; 512], signature].concat()),
        Err(Damaged)
    );
    // With the signature of another key, and with another key
    let other = addon(&entries, &OTHER_KEY);
    let other = other.last_chunk::<128>().unwrap();
    assert_eq!(read(&[archive, other].concat()), Err(Damaged));
    // The signature first of all: what the archive says is not looked at
    let mut early = whole.clone();
    early[at(b"\"name\"")] = b'x';
    assert_eq!(read(&early), Err(Damaged));
    // A signature by nobody
    let unsigned = |key: &str| {
        let entries = [&entries[..], &[file("addon.key", key)]].concat();
        read(&[super::packages::archive(&entries), vec![0; 128]].concat())
    };
    assert_eq!(unsigned("no key"), Err(Field("addon.key")));
    assert_eq!(unsigned(KEY.public), Err(Damaged));
    let bare = [super::packages::archive(&entries), vec![0; 128]].concat();
    assert_eq!(read(&bare), Err(missing("addon.key")));
}

#[test]
fn writes_the_files_for_root_only() {
    let more = [
        entry("lib/", FOLDER, "", b""),
        file("lib/x.php", "<?php 1;"),
        file("a/b/c", ""),
    ];
    let package = module_with(&info(), &more).unwrap();
    let place = Folder::new("extract");
    let folder = place.path().join("code");
    package.extract(&folder).unwrap();
    for (name, mode) in [("", 0o700), ("lib", 0o700), ("a/b", 0o700), ("INFO", 0o600)] {
        let found = std::fs::symlink_metadata(folder.join(name)).unwrap();
        assert_eq!(found.permissions().mode() & 0o7777, mode, "{name}");
    }
    assert_eq!(
        std::fs::read(folder.join("lib/x.php")).unwrap(),
        b"<?php 1;"
    );
    assert!(package.extract(&folder).is_err(), "over what is there");
    let plugin = package.plugin(&folder);
    assert_eq!(
        (plugin.format, &*plugin.entry, &*plugin.class),
        (Format::Dlm, "search.php", "DcTestSearch")
    );
    assert_eq!((plugin.folder, plugin.account), (folder, true));
}
