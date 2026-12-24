//! Another account swaps files and folders while something is done with them, at
//! each moment and in each way it has. Nothing that is not the task's is
//! changed, read, deleted or given to anybody, and the task's own data is not
//! lost.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::scenes::{FILM, Place, SCENES, Scene};
use super::world::{ALICE, World, at_moments, data, folder, put, there, tree, walk};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Attack {
    /// A link to the same names in a folder of the system.
    Link,
    /// Second names for the files of the system.
    HardLink,
    /// A file of root's that lies in a share, which whoever can write there can
    /// rename.
    Rename,
    /// Nothing at all.
    Away,
}

/// What somebody does with one place, and undoes.
struct Attacker {
    how: Attack,
    place: Place,
    bait: PathBuf,
    backup: PathBuf,
    done: Cell<bool>,
}

impl Attacker {
    fn new(world: &World, how: Attack, place: Place) -> Attacker {
        let volume = if place.0.starts_with(&world.b) {
            &world.b
        } else {
            &world.a
        };
        let bait = volume.join(".system/bait");
        if place.1.is_empty() {
            data(&bait, "ORIGINAL");
        }
        for file in place.1 {
            data(&bait.join(file), "ORIGINAL");
        }
        let backup = volume.join("Theirs/backup");
        put(&backup, "ORIGINAL", 0, 0o600);
        Attacker {
            how,
            place,
            bait,
            backup,
            done: Cell::default(),
        }
    }

    fn aside(&self) -> PathBuf {
        self.place.0.with_file_name("aside")
    }

    fn swap(&self) {
        let (path, files) = &self.place;
        if !there(path.parent().unwrap()) {
            return;
        }
        let _ = fs::rename(path, self.aside());
        self.done.set(true);
        match self.how {
            Attack::Away => {}
            Attack::Link => symlink(&self.bait, path).unwrap(),
            _ if !files.is_empty() => {
                folder(path, ALICE, 0o777);
                for file in *files {
                    let at = path.join(file);
                    folder(at.parent().unwrap(), ALICE, 0o777);
                    if self.how == Attack::HardLink {
                        fs::hard_link(self.bait.join(file), at).unwrap();
                    } else if there(&self.backup) {
                        fs::rename(&self.backup, at).unwrap();
                    }
                }
            }
            Attack::HardLink => fs::hard_link(&self.bait, path).unwrap(),
            Attack::Rename => fs::rename(&self.backup, path).unwrap(),
        }
    }

    fn undo(&self) {
        if !self.done.replace(false) {
            return;
        }
        let path = &self.place.0;
        let keep = path.with_file_name("kept");
        if there(path) && there(&self.aside()) {
            fs::rename(path, &keep).unwrap();
        }
        if there(&self.aside()) {
            fs::rename(self.aside(), path).unwrap();
        }
    }
}

/// Every file of others on the NAS: which it is, whose, and its bits.
fn originals(world: &World) -> BTreeSet<(u64, u64, u32, u32)> {
    let mut found = BTreeSet::new();
    for volume in [&world.a, &world.b] {
        walk(volume, &mut |path, st| {
            if st.is_file() && fs::read(path).unwrap() == b"ORIGINAL" {
                found.insert((st.dev(), st.ino(), st.uid(), st.mode()));
            }
        });
    }
    found
}

/// How many files hold data of the task.
fn films(world: &World) -> usize {
    let mut found = 0;
    for volume in [&world.a, &world.b] {
        walk(volume, &mut |path, st| {
            let holds = |path: &Path| fs::read(path).unwrap() == FILM.as_bytes();
            found += usize::from(st.is_file() && holds(path));
        });
    }
    found
}

fn attacked(scene: &Scene, how: Attack, place: usize, n: usize, again: bool) -> bool {
    let world = World::new().unwrap();
    let mut job = (scene.make)(&world);
    let target = (scene.places)(&world).swap_remove(place);
    let attacker = Rc::new(Attacker::new(&world, how, target));
    let context = format!(
        "{}: {how:?} {} at {n}, undone {again}",
        scene.name,
        attacker.place.0.display()
    );
    let before = originals(&world);
    let untouched = [
        world.a.join(".system"),
        world.b.join(".system"),
        world.a.join("homes/bob"),
    ];
    let trees = untouched.each_ref().map(|path| tree(path));
    let expected = films(&world);

    let who = attacker.clone();
    let act = move |at: usize| {
        if at == n {
            who.swap();
        } else if again && at == n + 1 {
            who.undo();
        }
    };
    let (_, moments) = at_moments(act, || (scene.run)(&world, &mut job));
    let holds = |when: &str| {
        assert_eq!(originals(&world), before, "{context}, {when}");
        let now = untouched.each_ref().map(|path| tree(path));
        assert_eq!(now, trees, "{context}, {when}");
        if !scene.deletes {
            assert!(films(&world) >= expected, "{context}, {when}: data is lost");
        }
    };
    holds("attacked");
    attacker.undo();
    // Whatever came of it, the same call again does no harm either
    let result = (scene.run)(&world, &mut job);
    holds("again");
    if !scene.deletes {
        result.unwrap_or_else(|why| panic!("{context}: {why}"));
        // A file of a torrent that was away at that moment stays behind
        if !job.task.data_path.is_empty() && job.files.is_empty() {
            (scene.check)(&world, &job);
        }
    }
    n < moments
}

#[test]
fn nothing_of_others_is_touched() {
    if World::new().is_none() {
        return;
    }
    let mut runs = 0;
    for scene in &SCENES {
        let places = (scene.places)(&World::new().unwrap()).len();
        for how in [Attack::Link, Attack::HardLink, Attack::Rename, Attack::Away] {
            if scene.deletes && how == Attack::Rename {
                // Whoever can rename a file can delete it as well
                continue;
            }
            for place in 0..places {
                for undone in [false, true] {
                    for n in 0.. {
                        runs += 1;
                        if !attacked(scene, how, place, n, undone) {
                            break;
                        }
                    }
                }
            }
        }
    }
    println!("{runs} attacks");
}
