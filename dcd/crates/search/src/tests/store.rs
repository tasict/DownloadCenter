use super::*;
use crate::tests::bench::{Folder, source, values};
use crate::tests::packages::{file, module};

fn open(folder: &Folder) -> Store {
    Store::open(folder.path().to_owned()).unwrap()
}

fn plugin(text: &str) -> Plugin {
    Plugin::read(text.as_bytes()).unwrap()
}

fn switched(on: bool) -> Edit {
    Edit {
        enabled: Some(on),
        ..Edit::default()
    }
}

fn set(settings: &[(&str, &str)]) -> Edit {
    Edit {
        values: values(settings),
        ..Edit::default()
    }
}

fn mode(folder: &Folder, name: &str) -> u32 {
    let data = fs::metadata(folder.path().join(name)).unwrap();
    data.permissions().mode() & 0o7777
}

const INFO: &str = r#"{"name":"testsearch","displayname":"Test search","description":"A <b>module</b>",
    "version":"1.0","site":"https://search.example.org/","module":"search.php","type":"search",
    "class":"DcTestSearch","accountsupport":true}"#;

fn package(version: &str) -> Package {
    let info = INFO.replace("1.0", version);
    let data = module(&[
        file("INFO", &info),
        file("search.php", &format!("<?php // {version}")),
    ]);
    Package::read("t.dlm", &data).unwrap()
}

fn consent() -> Consent {
    Consent {
        user: "admin".to_owned(),
        time: 1,
    }
}

#[test]
fn everything_is_there_again() {
    let folder = Folder::new();
    let store = open(&folder);
    for source in store.all() {
        assert!(source.builtin);
        assert_eq!(source.enabled, source.plugin.enabled_by_default());
    }
    let mine = store.install(
        plugin(&source("mine", "api.example.org")),
        false,
        false,
        &values(&[]),
    );
    let mine = mine.unwrap();
    assert!(!mine.enabled);
    assert_eq!(mine.kind(), "custom");
    let edit = Edit {
        enabled: Some(true),
        ..set(&[("key", "SECRET")])
    };
    store.edit("mine", edit).unwrap();
    store.edit("kiwix", switched(false)).unwrap();
    let server = Plugin::torznab(&store.new_id("Jackett"), "Jackett").unwrap();
    let settings = [("url", "http://192.168.1.20:9117/api"), ("apikey", "JKEY")];
    store
        .install(server, true, false, &values(&settings))
        .unwrap();
    // Without a new key the old one stays
    store
        .edit(
            "jackett",
            set(&[("apikey", " "), ("url", "http://192.168.1.21:9117/x")]),
        )
        .unwrap();

    let store = open(&folder);
    let mine = store.get("mine").unwrap();
    assert!(mine.enabled && mine.is_ready());
    assert_eq!(mine.values, values(&[("key", "SECRET")]));
    assert!(!store.get("kiwix").unwrap().enabled);
    let server = store.get("jackett").unwrap();
    assert!(server.enabled);
    assert_eq!(server.kind(), "torznab");
    let settings = [("url", "http://192.168.1.21:9117/x"), ("apikey", "JKEY")];
    assert_eq!(server.values, values(&settings));

    for file in ["state.json", "plugins/mine.json", "plugins/jackett.json"] {
        assert_eq!(mode(&folder, file), 0o600, "{file}");
    }
    for name in [".", "plugins"] {
        assert_eq!(mode(&folder, name), 0o700, "{name}");
    }
    let file = folder.read("plugins/jackett.json");
    assert!(
        !file.contains("JKEY") && !file.contains("192.168"),
        "{file}"
    );

    // Only a server gets another name
    let named = |name: &str| Edit {
        name: Some(name.to_owned()),
        ..Edit::default()
    };
    store.edit("jackett", named(" Jackett at home ")).unwrap();
    assert_eq!(
        open(&folder).get("jackett").unwrap().plugin.name(),
        "Jackett at home"
    );
    assert!(store.edit("mine", named("Other")).is_err());
    store.edit("mine", named("MINE")).unwrap();
    assert!(store.edit("kiwix", named("Other")).is_err());
    assert!(store.edit("mine", set(&[("nope", "x")])).is_err());

    assert_eq!(store.remove("kiwix"), Err(Error::Builtin));
    assert_eq!(store.remove("nothere"), Err(Error::NoSource));
    store.remove("mine").unwrap();
    assert!(!folder.path().join("plugins/mine.json").exists());
    assert!(!folder.read("state.json").contains("SECRET"));
    assert!(open(&folder).get("mine").is_none());
}

#[test]
fn rules() {
    let folder = Folder::new();
    let store = open(&folder);
    let install = |text: &str, replace, settings| {
        store.install(plugin(text), false, replace, &values(settings))
    };
    let own = String::from_utf8(
        builtin::find("internet-archive")
            .unwrap()
            .to_file()
            .unwrap(),
    );
    assert_eq!(install(&own.unwrap(), true, &[]), Err(Error::Taken));
    let mine = source("mine", "api.example.org");
    install(&mine, false, &[("key", "K")]).unwrap();
    assert_eq!(install(&mine, false, &[]), Err(Error::Taken));
    store.edit("mine", switched(true)).unwrap();
    // A new version keeps what was decided
    let new = install(&mine.replace("MINE", "Mine 2"), true, &[]).unwrap();
    assert!(new.enabled);
    assert_eq!(new.values, values(&[("key", "K")]));
    assert_eq!(new.plugin.name(), "Mine 2");

    for (name, id) in [
        ("My Jackett", "my-jackett"),
        ("Kiwix", "kiwix-2"),
        ("!!", "torznab"),
        ("mine", "mine-2"),
        ("Prowlarr (LAN)", "prowlarr-lan"),
    ] {
        assert_eq!(store.new_id(name), id, "{name}");
    }
    let long = store.new_id(&"a".repeat(80));
    assert!(Plugin::torznab(&long, "x").is_ok(), "{long}");

    for number in store.all().len()..MAX_SOURCES {
        install(
            &source(&format!("p{number}"), "api.example.org"),
            false,
            &[],
        )
        .unwrap();
    }
    assert_eq!(store.all().len(), MAX_SOURCES);
    let more = source("one-more", "api.example.org");
    assert_eq!(install(&more, false, &[]), Err(Error::TooMany));
    assert_eq!(
        store.install_program(&package("1.0"), consent(), false),
        Err(Error::TooMany)
    );
    // One can still take the place of another
    install(&mine, true, &[]).unwrap();
}

#[test]
fn damaged_files() {
    let folder = Folder::new();
    let store = open(&folder);
    let mine = source("mine", "api.example.org");
    store
        .install(plugin(&mine), true, false, &values(&[("key", "K")]))
        .unwrap();
    let write = |name: &str, text: &[u8]| fs::write(folder.path().join(name), text).unwrap();
    write("state.json", b"{broken");
    // A later version has made it a built-in one
    write(
        "plugins/fedora.json",
        &builtin::find("fedora").unwrap().to_file().unwrap(),
    );
    write(
        "plugins/other.json",
        source("different", "api.example.org").as_bytes(),
    );
    write("plugins/bad.json", br#"{"script":1}"#);

    let store = open(&folder);
    let aside = |name: &str| name.starts_with("state.json.bad-");
    let files = fs::read_dir(folder.path())
        .unwrap()
        .map(|file| file.unwrap().file_name());
    let files = files.filter(|name| aside(&name.to_string_lossy()));
    let files = Vec::from_iter(files);
    assert_eq!(files.len(), 1);
    assert_eq!(folder.read(&files[0].to_string_lossy()), "{broken");
    assert!(!store.get("mine").unwrap().enabled);
    assert!(store.get("fedora").unwrap().builtin);
    assert!(folder.path().join("plugins/fedora.json").exists());
    for id in ["different", "other", "bad"] {
        assert!(store.get(id).is_none(), "{id}");
    }
}

/// The version before reads and writes the same file.
#[test]
fn state_file() {
    let folder = Folder::new();
    let store = open(&folder);
    let mine = source("mine", "api.example.org");
    store
        .install(
            plugin(&mine),
            true,
            false,
            &values(&[("key", "<&>\"\u{2028}ü")]),
        )
        .unwrap();
    store
        .install_program(&package("1.0"), consent(), false)
        .unwrap();
    let edit = Edit {
        audience: Some(Audience::Administrators),
        ..Edit::default()
    };
    store.edit("kiwix", edit).unwrap();
    let sha256 = package("1.0").sha256;
    let written = format!(
        r#"{{
  "sources": {{
    "dlm-testsearch": {{
      "enabled": false,
      "code": {{
        "format": "dlm",
        "name": "testsearch",
        "display_name": "Test search",
        "version": "1.0",
        "description": "A \u003cb\u003emodule\u003c/b\u003e",
        "site": "https://search.example.org/",
        "entry": "search.php",
        "class": "DcTestSearch",
        "account": true,
        "sha256": "{sha256}",
        "consent": {{
          "user": "admin",
          "time": 1
        }}
      }}
    }},
    "kiwix": {{
      "audience": "admins"
    }},
    "mine": {{
      "enabled": true,
      "settings": {{
        "key": "\u003c\u0026\u003e\"\u2028ü"
      }}
    }}
  }}
}}"#
    );
    assert_eq!(folder.read("state.json"), written);
    let known = store.all();
    assert_eq!(open(&folder).all(), known);
    // Without its files a program is nothing
    fs::remove_dir_all(store.program_folder("dlm-testsearch")).unwrap();
    assert!(open(&folder).get("dlm-testsearch").is_none());
}

/// Makes a file impossible to write.
fn block(folder: &Folder, name: &str) {
    let path = folder.path().join(name);
    let _ = fs::remove_file(&path);
    fs::create_dir_all(path.join("x")).unwrap();
}

/// A new plugin with the keys of the old one could send them somewhere else, so
/// the state is stored first: whenever the power goes off, what is found then
/// belongs together.
#[test]
fn the_state_comes_first() {
    let folder = Folder::new();
    let store = open(&folder);
    let mine = source("mine", "api.example.org");
    store
        .install(plugin(&mine), true, false, &values(&[("key", "K")]))
        .unwrap();
    store
        .install_program(&package("1.0"), consent(), false)
        .unwrap();
    let edit = Edit {
        enabled: Some(true),
        ..set(&[("username", "u"), ("password", "p")])
    };
    store.edit("dlm-testsearch", edit).unwrap();
    let before = store.all();
    let file = folder.read("plugins/mine.json");
    let state = folder.read("state.json");

    block(&folder, "state.json");
    let other = source("mine", "other.example.org");
    let install = || store.install(plugin(&other), false, true, &values(&[]));
    assert_eq!(install(), Err(Error::Internal));
    assert_eq!(folder.read("plugins/mine.json"), file);
    let result = store.install_program(&package("2.0"), consent(), true);
    assert_eq!(result, Err(Error::Internal));
    assert_eq!(
        folder.read("code/dlm-testsearch/search.php"),
        "<?php // 1.0"
    );
    assert_eq!(store.all(), before);

    // And goes back when the plugin cannot be written
    fs::remove_dir_all(folder.path().join("state.json")).unwrap();
    block(&folder, "plugins/mine.json");
    assert_eq!(install(), Err(Error::Internal));
    assert_eq!(folder.read("state.json"), state);
    assert_eq!(store.all(), before);
    let left = fs::read_dir(folder.path().join("code")).unwrap().count();
    assert_eq!(left, 1);
}

/// What a change left that was cut off can have keys in it. Sources stay, and
/// so does what somebody else put there.
#[test]
fn leftovers_go() {
    let folder = Folder::new();
    drop(open(&folder));
    let (code, plugins) = (folder.path().join("code"), folder.path().join("plugins"));
    for left in [".new-0a", ".old-0a", "mine", ".mine"] {
        fs::create_dir_all(code.join(left).join("lib")).unwrap();
        fs::write(code.join(left).join("lib/a.php"), "x").unwrap();
    }
    let files = [
        folder.path().join(".tmp-0a"),
        plugins.join(".tmp-0b"),
        folder.path().join("state.json.bad-1"),
        plugins.join("notes.txt"),
    ];
    for file in &files {
        fs::write(file, "x").unwrap();
    }
    drop(open(&folder));
    assert_eq!(files.map(|file| file.exists()), [false, false, true, true]);
    let mut kept = Vec::from_iter(fs::read_dir(code).unwrap().map(|e| e.unwrap().file_name()));
    kept.sort();
    assert_eq!(kept, [".mine", "mine"]);
}
