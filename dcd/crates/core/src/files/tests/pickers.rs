//! The folders people choose from and make.

use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::Path;

use dcd_qts::{Place, Qts};

use super::world::{ALICE, BOB, GROUP, World, folder, names, put, set, there};
use crate::files::{Files, FolderError};

#[test]
fn links_out_of_the_shares() {
    let Some(world) = World::new() else { return };
    let files = &world.files;
    let base = world.download().join("base");
    for name in ["sub", ".hidden", "@system", "#recycle", "a 10", "a 9"] {
        folder(&base.join(name), 0, 0o777);
    }
    put(&base.join("file"), "x", 0, 0o666);
    symlink("/etc", base.join("out")).unwrap();
    symlink(world.a.join(".system"), base.join("system")).unwrap();
    symlink("file", base.join("to a file")).unwrap();
    symlink(world.download(), base.join("in")).unwrap();
    let shown = "Download/base";
    assert_eq!(files.find_folder("admin", shown).as_ref(), Some(&base));
    let inner = files.find_folder("admin", "Download/base/in");
    assert_eq!(inner, Some(world.download()));
    for out in [
        "Download/base/out",
        "Download/base/system",
        "Download/../Public",
    ] {
        assert_eq!(files.find_folder("admin", out), None, "{out}");
    }
    let list = files.list_folders(&base, shown).unwrap();
    let listed: Vec<_> = list.iter().map(|folder| &*folder.name).collect();
    assert_eq!(listed, ["a 9", "a 10", "in", "sub"]);
    for folder in &list {
        assert_eq!(folder.path, format!("{shown}/{}", folder.name));
        assert!(folder.writable && folder.choosable && folder.free.is_none());
    }
    let make = |parent: &str, name: &str| files.make_folder("admin", parent, name);
    assert_eq!(make(shown, "New 2").unwrap(), format!("{shown}/New 2"));
    assert_eq!(make(shown, "New 2"), Err(FolderError::Exists));
    assert_eq!(make(shown, "out"), Err(FolderError::Exists));
    assert_eq!(make(shown, "file"), Err(FolderError::Exists));
    assert_eq!(make(shown, ".x"), Err(FolderError::BadName));
    assert_eq!(make("Download/base/out", "x"), Err(FolderError::NotFound));
    assert_eq!(make("homes", "x"), Err(FolderError::NotAllowed));
    assert!(!there(Path::new("/etc/x")));
    let gone = files.list_folders(&base.join("gone"), "x");
    assert_eq!(gone, Err(FolderError::NotFound));
}

/// In a home it belongs to whoever's home it is, elsewhere to nobody.
#[test]
fn whose_a_new_folder_is() {
    let Some(world) = World::new() else { return };
    let files = &world.files;
    for (account, parent, uid, gid) in [
        ("alice", "home/Download", ALICE, GROUP),
        ("admin", "homes/bob/Download", BOB, GROUP),
        ("alice", "Public", 0, 0),
        ("admin", "Media", 0, 0),
    ] {
        let made = files.make_folder(account, parent, "New").unwrap();
        let real = files.find_folder(account, &made).unwrap();
        let st = fs::metadata(real).unwrap();
        assert_eq!((st.uid(), st.gid()), (uid, gid), "{parent}");
        // Whatever bits the daemon gives other files
        assert_eq!(st.mode() & 0o700, 0o700);
    }
}

/// Of a user who does not choose.
#[test]
fn the_download_folder() {
    let Some(world) = World::new() else { return };
    let (home, download) = (world.a.join("homes/alice"), world.home("alice"));
    let found = || world.files.download_folder("alice");
    assert_eq!(found(), download);
    fs::remove_dir(&download).unwrap();
    assert_eq!(found(), download, "made again");
    assert_eq!(super::world::uid(&download), ALICE);
    fs::remove_dir(&download).unwrap();
    folder(&home.join("Files"), ALICE, 0o755);
    symlink("Files", &download).unwrap();
    assert_eq!(found(), home.join("Files"), "a link within the home");
    for elsewhere in [world.a.join("homes/bob"), home.clone(), "/etc".into()] {
        fs::remove_file(&download).unwrap();
        symlink(&elsewhere, &download).unwrap();
        assert_eq!(found(), home, "a link to {}", elsewhere.display());
    }
    fs::remove_file(&download).unwrap();
    put(&download, "a file", ALICE, 0o644);
    assert_eq!(found(), home);
    let nobody = world.files.download_folder("nobody");
    assert_eq!(nobody, world.a.join("Public"));
    // The home itself is a link
    fs::rename(&home, world.a.join("homes/x")).unwrap();
    symlink(world.a.join("homes/bob"), &home).unwrap();
    assert_eq!(found(), world.a.join("Public"));
    assert_eq!(
        names(&world.a.join("homes/bob")),
        set(["Download", "secret"])
    );
}

/// The lists are read again when the file they come from has changed, and
/// always without the cache.
#[test]
fn after_a_change_of_the_shares() {
    let root = std::env::temp_dir().join(format!("dcd-shares-{}", std::process::id()));
    fs::create_dir_all(root.join("etc/config")).unwrap();
    let write = |names: &[&str]| {
        let mut text = "[global]\n".to_owned();
        for name in names {
            fs::create_dir_all(root.join("share").join(name)).unwrap();
            text += &format!("[{name}]\npath = /share/{name}\n");
        }
        fs::write(root.join("etc/config/smb.conf"), text).unwrap();
    };
    let place = Place {
        root: root.clone(),
        ..Place::default()
    };
    let cached = Files::new(Qts::new(place.clone()));
    let uncached = Files::uncached(place);
    for list in [&["One"][..], &["One", "Two"], &["Two"]] {
        write(list);
        for files in [&cached, &uncached] {
            let shares = files.shared_folders();
            let found: Vec<_> = shares.iter().map(|share| &*share.name).collect();
            assert_eq!(found, list);
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn every_error_is_what_programs_know() {
    for (error, status, code) in [
        (FolderError::NotFound, 404, "folder_not_found"),
        (FolderError::BadName, 400, "bad_name"),
        (FolderError::Exists, 409, "folder_exists"),
        (FolderError::ReadOnly, 403, "folder_read_only"),
        (FolderError::NotAllowed, 403, "folder_not_allowed"),
    ] {
        assert_eq!((error.status(), error.code()), (status, code));
    }
}
