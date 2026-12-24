//! Files that are passed, and those that are written down.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use dcd_torrent::{Magnet, Torrent};

use super::world::{Scratch, torrent_with};
use crate::files::{Passing, open_official, read_info, torrent_file, write_down};
use crate::session::for_dc_bt;

/// Nobody can find them by a name, and what is read is what was written.
#[test]
fn passed_on() {
    let place = Scratch::new();
    let passing = Passing::new(place.join("run"));
    let mut file = fs::File::from(passing.give(b"content", 0o600).unwrap());
    let mut text = String::new();
    file.read_to_string(&mut text).unwrap();
    assert_eq!(text, "content");
    assert!(file.write_all(b"x").is_err());
    let mode = |file: &fs::File| file.metadata().unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(&file), 0o600);
    let everybody = fs::File::from(passing.give(b"", 0o644).unwrap());
    assert_eq!(mode(&everybody), 0o644);
    assert_eq!(fs::read_dir(place.join("run")).unwrap().count(), 0);

    let (theirs, ours) = passing.ask().unwrap();
    let mut theirs = fs::File::from(theirs);
    theirs.write_all(b"d1:ai1ee").unwrap();
    assert!(theirs.read_to_string(&mut text).is_err());
    let again = |length| {
        let (theirs, ours) = passing.ask().unwrap();
        fs::File::from(theirs).write_all(b"d1:ai1ee").unwrap();
        read_info(ours, length)
    };
    assert_eq!(read_info(ours, 8).unwrap(), b"d1:ai1ee");
    // More or less than it said
    assert!(again(7).is_err() && again(9).is_err());
    assert_eq!(fs::read_dir(place.join("run")).unwrap().count(), 0);
}

#[test]
fn a_torrent_from_a_link() {
    let (whole, hash) = torrent_with("one", &[("a", b"data")], "", 16384);
    let info = &whole[b"d4:info".len()..whole.len() - 1];
    let link = |more: &str| Magnet::parse(format!("magnet:?xt=urn:btih:{hash}{more}")).unwrap();
    assert_eq!(torrent_file(info, &[], &link("")), whole);
    let trackers = ["http://a/x".to_owned(), "udp://b:1".to_owned()];
    let seeds = "&ws=http%3A%2F%2Fw%2F&ws=http%3A%2F%2Fv%2F";
    let file = torrent_file(info, &trackers, &link(seeds));
    let torrent = Torrent::parse(file).unwrap();
    assert_eq!(torrent.info_hash(), hash);
    let read: Vec<_> = torrent.trackers().map(|url| url.into_owned()).collect();
    assert_eq!(read, trackers);
    let read: Vec<_> = torrent.web_seeds().map(|url| url.into_owned()).collect();
    assert_eq!(read, ["http://w/", "http://v/"]);
}

/// In place of what was there, whole or not at all.
#[test]
fn written_down() {
    let place = Scratch::new();
    let folder = place.join("torrents");
    for content in [&b"one"[..], b"another"] {
        write_down(&folder, "x.torrent", content).unwrap();
        let path = folder.join("x.torrent");
        assert_eq!(fs::read(&path).unwrap(), content);
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o600);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    }
    fs::create_dir(folder.join("y.torrent")).unwrap();
    assert!(write_down(&folder, "y.torrent", b"one").is_err());
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
}

/// Links are not followed: other accounts can write to the folders of the
/// official package.
#[test]
fn of_the_official_package() {
    let place = Scratch::new();
    let path = place.join("state");
    fs::write(&path, "state").unwrap();
    let mut text = String::new();
    let file = fs::File::from(open_official(&path).unwrap());
    (&file).read_to_string(&mut text).unwrap();
    assert_eq!(text, "state");
    std::os::unix::fs::symlink(&path, place.join("link")).unwrap();
    assert!(open_official(&place.join("link")).is_err());
    assert!(open_official(&place.join("none")).is_err());
    assert!(open_official(&place).is_err());
}

/// Mounted so that the kernel does not mount any of it once more.
struct Unbindable<'a>(&'a Path);

impl Unbindable<'_> {
    fn new(at: &Path) -> Option<Unbindable<'_>> {
        let mount = |arguments: &[&str]| {
            let command = Command::new("mount").args(arguments).arg(at).output();
            command.is_ok_and(|done| done.status.success())
        };
        if !mount(&["-t", "tmpfs", "none"]) {
            eprintln!("nothing can be mounted here: NOTHING WAS TESTED");
            return None;
        }
        let mounted = Unbindable(at);
        assert!(mount(&["--make-unbindable"]));
        Some(mounted)
    }
}

impl Drop for Unbindable<'_> {
    fn drop(&mut self) {
        let _ = Command::new("umount").arg(self.0).status();
    }
}

/// From such a folder dc-bt could reach the others beside it, and those above.
#[test]
fn a_folder_that_cannot_be_kept_apart() {
    let base = Scratch::new();
    let Some(volume) = Unbindable::new(&base) else {
        return;
    };
    for (above, mode, is_given) in [("closed", 0o700, true), ("open", 0o755, false)] {
        let above = volume.0.join(above);
        let folder = above.join("folder");
        fs::create_dir_all(&folder).unwrap();
        fs::set_permissions(&above, fs::Permissions::from_mode(mode)).unwrap();
        let given = for_dc_bt(fs::File::open(&folder).unwrap(), &folder);
        assert_eq!(
            given.is_ok_and(|given| given.is_none()),
            is_given,
            "{above:?}"
        );
    }
}
