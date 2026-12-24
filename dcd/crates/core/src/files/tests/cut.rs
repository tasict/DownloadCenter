//! The daemon is killed at each moment, or told to stop, and does the same again
//! after its start: it ends as if nothing had happened.

use std::collections::BTreeMap;

use super::scenes::{SCENES, Scene};
use super::world::{ALICE, World, age, at_moments, killed, now, put, there, tree, walk};

type Tree = BTreeMap<String, (u32, String)>;

fn everything(world: &World) -> [Tree; 2] {
    [tree(&world.a), tree(&world.b)]
}

/// How it ends when nothing happens.
fn undisturbed(scene: &Scene) -> Option<[Tree; 2]> {
    let world = World::new()?;
    let mut job = (scene.make)(&world);
    (scene.run)(&world, &mut job).unwrap_or_else(|why| panic!("{}: {why}", scene.name));
    (scene.check)(&world, &job);
    Some(everything(&world))
}

#[test]
fn killed_twice() {
    for scene in &SCENES {
        let Some(wanted) = undisturbed(scene) else {
            return;
        };
        'first: for first in 0.. {
            for second in 0.. {
                let world = World::new().unwrap();
                let mut job = (scene.make)(&world);
                if killed(first, || (scene.run)(&world, &mut job)).is_some() {
                    break 'first;
                }
                let ended = killed(second, || (scene.run)(&world, &mut job).unwrap());
                let context = format!("{}: killed at {first} and {second}", scene.name);
                (scene.run)(&world, &mut job).unwrap_or_else(|why| panic!("{context}: {why}"));
                (scene.check)(&world, &job);
                assert_eq!(everything(&world), wanted, "{context}");
                if ended.is_some() {
                    break;
                }
            }
        }
    }
}

/// From some moment on it is told to stop.
#[test]
fn stopped() {
    for scene in &SCENES {
        let Some(wanted) = undisturbed(scene) else {
            return;
        };
        for n in 0.. {
            let world = World::new().unwrap();
            let mut job = (scene.make)(&world);
            let stopping = job.stopping.clone();
            let stop = move |at: usize| {
                if at >= n {
                    stopping.set(true);
                }
            };
            let (_, moments) = at_moments(stop, || (scene.run)(&world, &mut job));
            job.stopping.set(false);
            (scene.run)(&world, &mut job).unwrap();
            (scene.check)(&world, &job);
            assert_eq!(everything(&world), wanted, "{}: at {n}", scene.name);
            if n >= moments {
                break;
            }
        }
    }
}

/// Before it is back, somebody has put files where the task had, or will have,
/// its own. They stay.
#[test]
fn killed_and_others_come_between() {
    for scene in &SCENES {
        if undisturbed(scene).is_none() {
            return;
        }
        for n in 0.. {
            let world = World::new().unwrap();
            let mut job = (scene.make)(&world);
            if scene.deletes {
                // All it had is older
                walk(&world.a, &mut |path, st| {
                    if st.is_file() {
                        age(path, 2);
                    }
                });
                job.task.removed_at = now() - 60;
            }
            let ended = killed(n, || (scene.run)(&world, &mut job)).is_some();
            job.resumed = true;
            let mut theirs = Vec::new();
            for (path, files) in (scene.places)(&world) {
                let inside = files.iter().map(|file| path.join(file));
                let paths = files.is_empty().then(|| path.clone());
                for path in inside.chain(paths) {
                    if !there(&path) {
                        put(&path, "THEIRS", ALICE, 0o644);
                        theirs.push(path);
                    }
                }
            }
            let context = format!("{}: killed at {n}", scene.name);
            let again = (scene.run)(&world, &mut job);
            for path in &theirs {
                let now = std::fs::read_to_string(path).ok();
                assert_eq!(now.as_deref(), Some("THEIRS"), "{context}: {path:?}");
            }
            again.unwrap_or_else(|why| panic!("{context}: {why}"));
            if !scene.deletes {
                (scene.check)(&world, &job);
            }
            if ended {
                break;
            }
        }
    }
}
