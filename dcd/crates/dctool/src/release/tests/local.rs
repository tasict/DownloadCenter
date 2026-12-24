use std::fs;
use std::os::unix::fs::PermissionsExt;

use dcd_release::{INFO_NAME, PublicKey, SIGNATURE_NAME, SUMS_NAME};

use super::super::{COMMANDS, SCHEMA, packages};
use super::{CHANGELOG, Folder, Outcome, run_local};

#[test]
fn keys_are_never_overwritten() {
    let folder = Folder::new("keygen");
    let (key, public) = (folder.path("key"), folder.path("pub"));
    let args = ["-key", &*key, "-pub", &*public];
    let made = run_local("keygen", &args);
    let id = PublicKey::parse(folder.read("pub").as_bytes())
        .unwrap()
        .id();
    let expected = format!(
        "key {id}: private key in {key} (keep it secret), public key in {public} (commit it)\n"
    );
    assert_eq!(made, Outcome::new(0, &expected, ""));
    let mode = |path: &str| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&key), 0o600);
    assert_eq!(mode(&public) & 0o600, 0o600);

    let before = [folder.read("key"), folder.read("pub")];
    let refused = |path: &str| {
        format!(
            "dctool release keygen: {path} already exists; a new key would make earlier releases unverifiable by older versions\n"
        )
    };
    assert_eq!(
        run_local("keygen", &args),
        Outcome::new(1, "", &refused(&key))
    );
    assert_eq!([folder.read("key"), folder.read("pub")], before);
    // One of them is enough, and so is a link to nowhere
    fs::remove_file(&key).unwrap();
    assert_eq!(
        run_local("keygen", &args),
        Outcome::new(1, "", &refused(&public))
    );
    fs::remove_file(&public).unwrap();
    std::os::unix::fs::symlink("nowhere", &key).unwrap();
    assert_eq!(
        run_local("keygen", &args),
        Outcome::new(1, "", &refused(&key))
    );
    assert!(!fs::exists(&public).unwrap());
}

#[test]
fn notes() {
    let folder = Folder::new("notes");
    let changelog = folder.write("CHANGELOG.md", CHANGELOG);
    let notes =
        |version: &str| run_local("notes", &["-version", version, "-changelog", &changelog]);
    assert_eq!(notes("2.0.0"), Outcome::new(0, "- A new daemon\n", ""));
    let missing = notes("2.0.1");
    assert_eq!((missing.code, &*missing.out), (1, ""));
    assert!(
        missing.errors.starts_with("dctool release notes: "),
        "{missing:?}"
    );
}

#[test]
fn sums_sign_and_check() {
    let folder = Folder::new("sums");
    let args = |version| ["-version", version, "-dir"].map(String::from);
    for version in ["1.5.1", "2.0.0", "2.0.0-beta.1"] {
        folder.release(version);
        let info = format!(r#"{{"version":"{version}","schema":{SCHEMA},"channel":"release"}}"#);
        assert_eq!(folder.read(INFO_NAME), info + "\n");
        let sums = folder.read(SUMS_NAME);
        assert_eq!(sums.lines().count(), 5, "{sums}");

        let (path, public) = (folder.path(""), folder.path("pub"));
        let mut check = args(version).to_vec();
        check.extend([path, "-pub".to_owned(), public]);
        let check: Vec<&str> = check.iter().map(String::as_str).collect();
        let checked = run_local("check", &check);
        let id = PublicKey::parse(folder.read("pub").as_bytes())
            .unwrap()
            .id();
        let expected = format!("{version}: 4 packages, list and signature (key {id}) check out\n");
        assert_eq!(checked, Outcome::new(0, &expected, ""));

        // One other byte anywhere, or a file less, and it is no release
        let mut names = packages(version).to_vec();
        names.extend([SUMS_NAME, SIGNATURE_NAME, INFO_NAME, "pub"].map(String::from));
        for name in &names {
            let path = folder.path(name);
            let good = fs::read(&path).unwrap();
            for at in [0, good.len() / 2, good.len() - 2] {
                let mut bad = good.clone();
                bad[at] ^= 1;
                fs::write(&path, bad).unwrap();
                let checked = run_local("check", &check);
                assert_eq!((checked.code, &*checked.out), (1, ""), "{name} {at}");
            }
            fs::remove_file(&path).unwrap();
            let checked = run_local("check", &check);
            assert_eq!((checked.code, &*checked.out), (1, ""), "without {name}");
            fs::write(&path, good).unwrap();
        }
        assert_eq!(run_local("check", &check).code, 0);
    }
}

/// Since 2.0.0 a set has to say itself that it is a release.
#[test]
fn a_test_package_is_no_release() {
    let folder = Folder::new("channel");
    folder.release("2.0.0");
    let (path, public, key) = (folder.path(""), folder.path("pub"), folder.path("key"));
    let check = ["-version", "2.0.0", "-dir", &path, "-pub", &public];
    let args = ["-version", "2.0.0", "-dir", &path, "-channel"];
    let sums = |channel| run_local("sums", &[&args[..], &[channel]].concat());
    let sign = || assert_eq!(run_local("sign", &["-key", &key, "-dir", &path]).code, 0);

    assert_eq!(sums("test"), Outcome::new(0, "", ""));
    let info = format!(r#"{{"version":"2.0.0","schema":{SCHEMA},"channel":"test"}}"#);
    assert_eq!(folder.read(INFO_NAME), info + "\n");
    sign();
    let error = "dctool release check: release.json does not say that 2.0.0 is a release\n";
    assert_eq!(run_local("check", &check), Outcome::new(1, "", error));
    let error = "dctool release sums: -channel is release or test\n";
    assert_eq!(sums("tests"), Outcome::new(1, "", error));
    assert_eq!(sums("release"), Outcome::new(0, "", ""));
    sign();
    assert_eq!(run_local("check", &check).code, 0);

    let sums = folder.read(SUMS_NAME);
    let old = dcd_release::parse_sums(sums.as_bytes()).unwrap();
    for info in [
        format!(r#"{{"version":"2.0.0","schema":{SCHEMA}}}"#),
        format!(r#"{{"version":"2.0.1","schema":{SCHEMA},"channel":"release"}}"#),
    ] {
        folder.write(INFO_NAME, &info);
        let mut list = old.clone();
        let (hash, _) = dcd_release::hash(info.as_bytes()).unwrap();
        list.insert(INFO_NAME.to_owned(), hash);
        folder.write(SUMS_NAME, dcd_release::format_sums(&list));
        sign();
        let checked = run_local("check", &check);
        assert_eq!((checked.code, &*checked.out), (1, ""), "{info}");
    }
}

#[test]
fn what_is_missing() {
    for command in COMMANDS {
        let nothing = run_local(command, &[]);
        assert_eq!((nothing.code, &*nothing.out), (1, ""), "{command}");
        let start = format!("dctool release {command}: missing ");
        assert!(nothing.errors.starts_with(&start), "{nothing:?}");
        let help = run_local(command, &["-h"]);
        assert_eq!(help.code, 0);
        let start = format!(
            "Usage of {command}:\n  -changelog string\n    \tCHANGELOG.md (default \"CHANGELOG.md\")\n"
        );
        assert!(help.errors.starts_with(&start), "{help:?}");
        let unknown = run_local(command, &["-x"]);
        assert_eq!(unknown.code, 2);
        let text = format!("flag provided but not defined: -x\n{}", help.errors);
        assert_eq!(unknown.errors, text);
    }
}
