use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::Path;
use std::time::{Duration, SystemTime};

use super::Folder;
use crate::authorities::Authorities;

/// Not a certificate, but a text that begins like one.
fn certificate(number: u8) -> String {
    format!("-----BEGIN CERTIFICATE-----\nMIIA{number:04}\n-----END CERTIFICATE-----\n")
}

struct Scene {
    folder: Folder,
    authorities: Authorities,
}

impl Scene {
    fn new(name: &str) -> Scene {
        let folder = Folder::new(name);
        let (system, own) = (folder.path().join("system"), folder.path().join("own"));
        fs::create_dir(&system).unwrap();
        fs::create_dir(&own).unwrap();
        let authorities = Authorities::new(&system, &own);
        Scene {
            folder,
            authorities,
        }
    }

    fn add(&self, name: &str, text: impl AsRef<[u8]>) {
        fs::write(self.folder.path().join("system").join(name), text).unwrap();
    }

    /// The numbers of the certificates in the merged file.
    fn merged(&self, list: &str) -> Vec<u8> {
        let file = self.authorities.file(Some(list.as_bytes())).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert!(!text.contains("PRIVATE"), "{text}");
        let numbers = (1..100).filter(|number| text.contains(&certificate(*number)));
        let numbers: Vec<u8> = numbers.collect();
        assert_eq!(text.matches("BEGIN").count(), numbers.len(), "{text}");
        numbers
    }
}

/// The list never takes the place of what the administrator has added.
#[test]
fn both_are_trusted() {
    let scene = Scene::new("both");
    let both = |a, b| certificate(a) + &certificate(b);
    scene.add("a.pem", both(1, 2));
    scene.add("b.pem", format!("# A comment\n{}", certificate(3)));
    scene.add("same.pem", certificate(1));
    scene.add(
        "key.pem",
        certificate(4).replace("CERTIFICATE", "PRIVATE KEY"),
    );
    scene.add("binary", [0xff, 0, 0xfe]);
    scene.add("cut.pem", &certificate(5)[..40]);
    let system = scene.folder.path().join("system");
    symlink("b.pem", system.join("12345678.0")).unwrap();
    symlink("nowhere", system.join("broken")).unwrap();
    fs::create_dir(system.join("folder")).unwrap();
    assert_eq!(scene.merged(&both(2, 6)), [1, 2, 3, 6]);
    let file = scene.folder.path().join("own/cacert.pem");
    assert_eq!(
        fs::metadata(file).unwrap().permissions().mode() & 0o777,
        0o644
    );
}

#[test]
fn without_a_list() {
    let scene = Scene::new("without-a-list");
    scene.add("a.pem", certificate(1));
    assert_eq!(scene.authorities.file(None), None);
    // A list with nothing in it, and a NAS without authorities
    assert_eq!(scene.merged(""), [1]);
    let nowhere = Authorities::new(Path::new("/nonexistent"), scene.folder.path());
    assert_eq!(nowhere.file(Some(b"")), None);
    assert!(nowhere.file(Some(certificate(1).as_bytes())).is_some());
    let unwritable = Authorities::new(Path::new("/nonexistent"), Path::new("/nonexistent"));
    assert_eq!(unwritable.file(Some(certificate(1).as_bytes())), None);
}

/// Made again when one of the two has changed, and only then.
#[test]
fn merged_once() {
    let scene = Scene::new("once");
    scene.add("a.pem", certificate(1));
    let list = certificate(9);
    assert_eq!(scene.merged(&list), [1, 9]);
    let file = scene.folder.path().join("own/cacert.pem");
    let inode = || fs::metadata(&file).unwrap().ino();
    let first = inode();
    for _ in 0..10 {
        scene.merged(&list);
    }
    assert_eq!(inode(), first);

    scene.add("b.pem", certificate(2));
    assert_eq!(scene.merged(&list), [1, 2, 9]);
    assert_ne!(inode(), first);
    // One in the place of another, at another time
    fs::remove_file(scene.folder.path().join("system/b.pem")).unwrap();
    scene.add("c.pem", certificate(3));
    let system = fs::File::open(scene.folder.path().join("system")).unwrap();
    system
        .set_modified(SystemTime::now() + Duration::from_secs(5))
        .unwrap();
    assert_eq!(scene.merged(&list), [1, 3, 9]);
    assert_eq!(scene.merged(&certificate(8)), [1, 3, 8]);
    fs::remove_file(&file).unwrap();
    assert_eq!(scene.merged(&certificate(8)), [1, 3, 8]);
}
