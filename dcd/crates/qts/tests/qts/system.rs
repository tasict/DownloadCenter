use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use dcd_qts::{Grant, Kind};

use crate::nas::Nas;

#[test]
fn accounts_that_can_sign_in() {
    let nas = Nas::default();
    nas.write(
        "etc/passwd",
        "joe:x:1003:100:::\nguest:x:1500:100:::\nadmin:x:0:0:::\nroot2:x:0:0:::\nhttpdusr:x:99:0:::\n\
         nobody:x:65534:65534:::\nbroken:x\nodd:x:many:100:::\ncarol:x:1001:100:::\n",
    );
    let qts = nas.qts();
    let accounts = qts.accounts();
    let list: Vec<_> = accounts
        .list()
        .iter()
        .map(|a| (a.name.as_str(), a.uid, a.gid, a.admin))
        .collect();
    assert_eq!(
        list,
        [
            ("admin", 0, 0, true),
            ("carol", 1001, 100, true),
            ("joe", 1003, 100, false)
        ]
    );
    assert_eq!(accounts.find("joe").map(|a| a.uid), Some(1003));
    assert_eq!(accounts.find("guest"), None);
    assert!(accounts.has_group("family") && !accounts.has_group("famil"));
}

#[test]
fn who_is_an_administrator() {
    let nas = Nas::default();
    let qts = nas.qts();
    assert!(qts.is_admin("admin") && qts.is_admin("carol"));
    assert!(!qts.is_admin("joe") && !qts.is_admin(""));
    // At once, not after half a minute
    nas.write("etc/group", "administrators:x:0:joe,DOMAIN\\ann\n");
    assert!(qts.is_admin("joe") && qts.is_admin("DOMAIN\\ann"));
    assert!(!qts.is_admin("carol"));
    // The account itself is one whatever the file says
    nas.remove("etc/group");
    assert!(qts.is_admin("admin") && !qts.is_admin("joe"));
}

#[test]
fn what_a_grant_names() {
    let nas = Nas::default();
    let qts = nas.qts();
    let exists = |name: &str, kind| {
        qts.exists(&Grant {
            name: name.into(),
            kind,
        })
    };
    assert!(exists("joe", Kind::LOCAL_USER) && !exists("ghost", Kind::LOCAL_USER));
    assert!(exists("family", Kind::LOCAL_GROUP) && !exists("joe", Kind::LOCAL_GROUP));
    assert!(exists("DOMAIN\\ghost", Kind::DOMAIN_USER));
    assert!(exists("DOMAIN\\ghosts", Kind::DOMAIN_GROUP));
}

const SMB: &str = "[global]\npath = /share/CACHEDEV1_DATA/global\n\
    [Web]\ncomment = path\nPath = /share/CACHEDEV1_DATA/Web \n\
    [download]\npath=/share/CACHEDEV1_DATA/Download\n\
    [Public]\npath = /share/CACHEDEV1_DATA/Public\n\
    [homes]\npath = /share/CACHEDEV1_DATA/homes\n\
    [home]\npath = /share/CACHEDEV1_DATA/homes/%u\n\
    [printers]\npath = /share/CACHEDEV1_DATA/Web\n\
    [@Recycle]\npath = /share/CACHEDEV1_DATA/Web\n\
    [.hidden]\npath = /share/CACHEDEV1_DATA/Web\n\
    [variable]\npath = /share/CACHEDEV1_DATA/%u\n\
    [elsewhere]\npath = /etc\n\
    [gone]\npath = /share/CACHEDEV1_DATA/gone\n\
    [file]\npath = /share/CACHEDEV1_DATA/file\n";

#[test]
fn shared_folders() {
    let nas = Nas::default();
    let qts = nas.qts();
    assert!(qts.folders().shares.is_empty());
    assert_eq!(qts.folders().homes, None);
    assert_eq!(qts.folders().public, Path::new("/share/Public"));

    let volume = nas.path("share/CACHEDEV1_DATA");
    for name in ["Web", "Download", "Public", "homes/joe", "%u", "global"] {
        fs::create_dir_all(volume.join(name)).unwrap();
    }
    fs::write(volume.join("file"), "").unwrap();
    symlink("CACHEDEV1_DATA/homes", nas.path("share/homes")).unwrap();
    nas.write("etc/config/smb.conf", SMB);
    let folders = qts.folders();
    let shares: Vec<_> = folders
        .shares
        .iter()
        .map(|share| (share.name.as_str(), share.path.to_str().unwrap()))
        .collect();
    assert_eq!(
        shares,
        [
            ("download", "/share/CACHEDEV1_DATA/Download"),
            ("Public", "/share/CACHEDEV1_DATA/Public"),
            ("Web", "/share/CACHEDEV1_DATA/Web")
        ]
    );
    let homes = Path::new("/share/CACHEDEV1_DATA/homes");
    assert_eq!(folders.homes.as_deref(), Some(homes));
    assert_eq!(folders.public, Path::new("/share/CACHEDEV1_DATA/Public"));
    let share = folders.share_of(&homes.join("joe/Download"));
    assert_eq!(share.map(|share| share.name).as_deref(), Some("homes"));

    // A folder that went is noticed after half a minute, a new list at once
    fs::remove_dir(volume.join("Web")).unwrap();
    assert_eq!(qts.folders().shares.len(), 3);
    nas.clock.advance(Duration::from_secs(31));
    assert_eq!(qts.folders().shares.len(), 2);
    nas.write(
        "etc/config/smb.conf",
        "[Public]\npath = /share/CACHEDEV1_DATA/Public\n",
    );
    assert_eq!(qts.folders().shares.len(), 1);
}

#[test]
fn whoever_must_not_wait_gets_the_folders_from_before() {
    let nas = Nas::default();
    let qts = nas.qts();
    let volume = nas.path("share/CACHEDEV1_DATA");
    for name in ["Web", "Download", "Public"] {
        fs::create_dir_all(volume.join(name)).unwrap();
    }
    nas.write("etc/config/smb.conf", SMB);
    assert_eq!(qts.folders().shares.len(), 3);

    let list = "[Public]\npath = /share/CACHEDEV1_DATA/Public\n";
    nas.write("etc/config/smb.conf", list);
    assert_eq!(qts.known_folders().shares.len(), 3);
    assert_eq!(qts.known_folders().shares.len(), 3);
    // Old enough: these are answered once more while a thread looks again
    nas.clock.advance(Duration::from_secs(31));
    assert_eq!(qts.known_folders().shares.len(), 3);
    let until = Instant::now() + Duration::from_secs(10);
    while qts.known_folders().shares.len() != 1 {
        assert!(Instant::now() < until, "nobody looked");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_change_of_the_privileges_shows() {
    let nas = Nas::default();
    let qts = nas.qts();
    assert_eq!(qts.privileges_stamp(), None);
    nas.write("etc/config/nas_priv2.db", "one");
    let before = qts.privileges_stamp();
    assert!(before.is_some() && before == qts.privileges_stamp());
    nas.write("etc/config/nas_priv2.db", "other");
    let after = qts.privileges_stamp();
    assert_ne!(before, after);
    nas.write("etc/config/nas_priv2.db-wal", "x");
    assert_ne!(after, qts.privileges_stamp());
}
