//! Taking over data that is at its destination already.

use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

use dcd_safefs::{Already, Dir, HandOver, Part as Handed, Snapshot};
use dcd_torrent::Torrent;
use sha1::{Digest, Sha1};

use super::world::{
    ALICE, BOB, GROUP, Job, World, acting, at_moments, folder, give, names, put, put_list, set,
    there, tree, uid,
};
use crate::files::adopt::{Adoption, Budget, Known, Layout, NotAdopted, Part, Wanted, adopt};

/// What somebody does to a file; the other one has Alice's folder too.
type Act = fn(&Path);
type ActAt = fn(&Path, &Path);

const ENGINE: (u32, u32) = (59_996, 59_996);

/// A torrent, and Alice's folder with what she has of it.
struct Show<'a> {
    world: &'a World,
    parts: Vec<Part>,
    contents: Vec<Vec<u8>>,
    piece_length: usize,
    pieces: Vec<u8>,
    owners: Vec<u32>,
    budget: Budget,
    root: &'static str,
    completes: bool,
    /// What it was told to have been copied.
    copied: RefCell<Vec<(PathBuf, Snapshot)>>,
    go_on: Box<dyn Fn() -> bool>,
}

impl Show<'_> {
    /// All of it is there.
    fn new<'a>(world: &'a World, piece_length: usize, files: &[(&str, &[u8])]) -> Show<'a> {
        for (place, owner) in [(world.home("alice"), ALICE), (world.work(), 0)] {
            let _ = fs::remove_dir_all(&place);
            folder(&place, owner, 0o755);
        }
        let mut show = Show {
            world,
            parts: Vec::new(),
            contents: Vec::new(),
            piece_length,
            pieces: Vec::new(),
            owners: vec![ALICE],
            budget: Budget::default(),
            root: "Show",
            completes: true,
            copied: RefCell::default(),
            go_on: Box::new(|| true),
        };
        for (path, content) in files {
            show.parts.push(Part {
                path: PathBuf::from(path),
                size: content.len() as u64,
                is_padding: false,
                wanted: true,
            });
            show.contents.push(content.to_vec());
        }
        show.hash();
        for i in 0..files.len() {
            show.lay(i);
        }
        show
    }

    fn hash(&mut self) {
        let hash = |piece: &[u8]| <[u8; 20]>::from(Sha1::digest(piece));
        let all = self.contents.concat();
        self.pieces = all.chunks(self.piece_length).flat_map(hash).collect();
    }

    /// Where Alice has it.
    fn at(&self, i: usize) -> PathBuf {
        let path = self.parts[i].path.strip_prefix("Show").unwrap();
        let folder = self.world.home("alice").join(self.root);
        PathBuf::from_iter(folder.join(path).components())
    }

    fn private(&self, i: usize) -> PathBuf {
        self.world.work().join(&self.parts[i].path)
    }

    fn lay(&self, i: usize) {
        self.lay_as(i, &self.contents[i]);
    }

    fn lay_as(&self, i: usize, content: &[u8]) {
        put(&self.at(i), "", ALICE, 0o644);
        fs::write(self.at(i), content).unwrap();
        for folder in self.at(i).ancestors().skip(1) {
            if folder == self.world.home("alice") {
                break;
            }
            give(folder, ALICE);
        }
    }

    fn adoption<R>(&self, does: impl FnOnce(Adoption<'_>) -> R) -> R {
        let seed = self.world.work().with_extension("seed");
        let other = Dir::open(&seed).ok();
        does(Adoption {
            layout: Layout {
                piece_length: self.piece_length as u64,
                pieces: &self.pieces,
                files: &self.parts,
            },
            private: &Dir::open(&self.world.work()).unwrap(),
            other: other.as_ref(),
            to: &Dir::open(&self.world.home("alice")).unwrap(),
            root: OsStr::new(self.root),
            owners: &self.owners,
            completes: self.completes,
            has_copy: &|path, now| {
                let copied = self.copied.borrow();
                copied.iter().any(|(of, was)| of == path && was == now)
            },
            knows: &|_| Known::Complete,
            copies: &|files| {
                let files = files
                    .iter()
                    .map(|(path, now)| (path.into(), (*now).clone()));
                self.copied.borrow_mut().extend(files);
                Ok(())
            },
            budget: self.budget,
            go_on: &self.go_on,
        })
    }

    fn adopt(&self) -> Result<usize, NotAdopted> {
        self.adoption(|adoption| {
            let adoptable = adoption.check()?;
            adoption.link(&adoptable, ENGINE)
        })
    }

    /// Which files the private folder has, each the very one that Alice has.
    fn taken(&self) -> Vec<usize> {
        let taken = (0..self.parts.len()).filter(|i| there(&self.private(*i)));
        let taken = Vec::from_iter(taken);
        for i in &taken {
            assert_eq!(ino(&self.private(*i)), ino(&self.at(*i)), "{i}");
        }
        taken
    }

    fn refused(&self, why: &str) {
        let error = self.adopt().unwrap_err();
        assert!(format!("{error:?}").starts_with(why), "{error:?}");
        assert_eq!(self.taken(), [0_usize; 0], "{why}");
    }
}

pub fn ino(path: &Path) -> u64 {
    fs::symlink_metadata(path).unwrap().ino()
}

/// Never the same byte all over.
pub fn film(len: usize) -> Vec<u8> {
    Vec::from_iter((0..len).map(|i| (i * 7 + i / 251) as u8))
}

const NAMES: [&str; 3] = ["Show/a.mkv", "Show/sub/b.mkv", "Show/sub/deep/c.mkv"];

/// Three files, the pieces go across.
fn three(world: &World) -> Show<'_> {
    let all = film(100);
    let (a, rest) = all.split_at(25);
    let (b, c) = rest.split_at(40);
    Show::new(world, 10, &[(NAMES[0], a), (NAMES[1], b), (NAMES[2], c)])
}

#[test]
fn all_that_is_there_is_taken_over() {
    let Some(world) = World::new() else { return };
    let show = three(&world);
    let before = tree(&world.home("alice"));
    // Where dcd ended before the engine got the folder it had made
    folder(&world.work().join("Show"), 0, 0o700);
    assert_eq!(show.adopt().unwrap(), 3);
    assert_eq!(show.taken(), [0, 1, 2]);
    assert_eq!(tree(&world.home("alice")), before);
    for made in ["Show", "Show/sub", "Show/sub/deep"] {
        let st = fs::metadata(world.work().join(made)).unwrap();
        assert_eq!((st.uid(), st.mode() & 0o777), (ENGINE.0, 0o700), "{made}");
    }
    // Once more: nothing of it is new
    assert_eq!(show.adopt().unwrap(), 0);
    assert_eq!(show.taken(), [0, 1, 2]);

    // A single file, which has another name at its destination
    let mut show = Show::new(&world, 10, &[("Show", &film(35))]);
    fs::rename(show.at(0), world.home("alice").join("Show (1)")).unwrap();
    show.root = "Show (1)";
    assert_eq!(show.adopt().unwrap(), 1);
    assert_eq!(show.taken(), [0]);
}

#[test]
fn it_goes_by_what_is_in_the_files() {
    let Some(world) = World::new() else { return };
    // One byte is another one, anywhere
    for (i, at) in [(0, 0), (0, 24), (1, 0), (1, 20), (2, 34)] {
        let show = three(&world);
        let file = fs::File::options().write(true).open(show.at(i)).unwrap();
        file.write_all_at(&[show.contents[i][at] ^ 1], at as u64)
            .unwrap();
        show.refused("Differs");
    }
    // The hashes are those of something else
    let mut show = three(&world);
    show.pieces.truncate(180);
    show.refused("NoHashes");
    show.pieces.truncate(171);
    show.refused("NoHashes");
    show.pieces.clear();
    show.refused("NoHashes");
    show.hash();
    show.piece_length = 0;
    show.refused("NoHashes");

    // What is not there, or not all of it, says nothing: those pieces are
    // still to be downloaded
    let show = three(&world);
    fs::remove_file(show.at(1)).unwrap();
    show.lay_as(2, &show.contents[2][..17]);
    assert_eq!(show.adopt().unwrap(), 2);
    assert_eq!(show.taken(), [0, 2]);
    // Less than a piece: it cannot be told, and stays hers alone
    let show = three(&world);
    show.lay_as(0, &show.contents[0][..9]);
    assert_eq!(show.adopt().unwrap(), 2);
    assert_eq!(show.taken(), [1, 2]);

    // The same byte all over can be anything
    let show = Show::new(&world, 10, &[(NAMES[0], &[0; 40]), (NAMES[1], &film(30))]);
    assert_eq!(show.adopt().unwrap(), 1);
    assert_eq!(show.taken(), [1]);
    Show::new(&world, 10, &[(NAMES[0], &[7; 40])]).refused("Unknown");
    // But not with its neighbour in the same piece
    let show = Show::new(&world, 10, &[(NAMES[0], &[0; 35]), (NAMES[1], &[1; 25])]);
    assert_eq!(show.adopt().unwrap(), 2);

    let show = three(&world);
    fs::remove_dir_all(show.world.home("alice").join("Show")).unwrap();
    show.refused("Nothing");
}

/// An engine that is not root cannot write the rest into Alice's files.
#[test]
fn a_copy_of_what_is_not_complete_for_an_engine_without_rights() {
    let Some(world) = World::new() else { return };
    let without = |change: &dyn Fn(&Show<'_>), linked: &[usize], copied: &[usize]| {
        let mut show = three(&world);
        show.completes = false;
        change(&show);
        let before = tree(&world.home("alice"));
        assert_eq!(show.adopt().unwrap(), linked.len() + copied.len());
        assert_eq!(tree(&world.home("alice")), before);
        let is_linked =
            |i: &usize| there(&show.at(*i)) && ino(&show.private(*i)) == ino(&show.at(*i));
        let all = Vec::from_iter((0..3).filter(|i| there(&show.private(*i))));
        let (links, copies): (Vec<_>, Vec<_>) = all.into_iter().partition(is_linked);
        assert_eq!((&*links, &*copies), (linked, copied));
        for i in copies {
            let st = fs::metadata(show.private(i)).unwrap();
            assert_eq!((st.uid(), st.gid(), st.nlink()), (ENGINE.0, ENGINE.1, 1));
            assert_eq!(st.mode() & 0o777, 0o644);
            assert_eq!(
                fs::read(show.private(i)).unwrap(),
                fs::read(show.at(i)).unwrap()
            );
        }
        let told = Vec::from_iter(show.copied.borrow().iter().map(|(path, _)| path.clone()));
        assert_eq!(
            told,
            Vec::from_iter(copied.iter().map(|i| PathBuf::from(NAMES[*i])))
        );
        // Once more: it has them
        assert_eq!(show.adopt().unwrap(), 0);
        show
    };
    without(&|_| {}, &[0, 1, 2], &[]);
    // Each ends within a piece: with that part of a neighbour missing, it lacks
    // one of its own
    let short = |i: usize| move |show: &Show<'_>| show.lay_as(i, &show.contents[i][..15]);
    without(&short(0), &[2], &[0, 1]);
    without(&short(2), &[0, 1], &[2]);
    without(&|show| fs::remove_file(show.at(2)).unwrap(), &[0], &[1]);
    let show = without(&|show| fs::remove_file(show.at(1)).unwrap(), &[], &[0, 2]);
    // She has changed hers: it goes on with the copy it has
    let copy = ino(&show.private(0));
    fs::write(show.at(0), &show.contents[0]).unwrap();
    assert_eq!(show.adopt().unwrap(), 0);
    assert_eq!(ino(&show.private(0)), copy);
}

/// The engine has to read them.
#[test]
fn files_that_are_closed_to_others() {
    let Some(world) = World::new() else { return };
    let close = |p: &Path| fs::set_permissions(p, fs::Permissions::from_mode(0o640)).unwrap();
    for (completes, listed) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut show = three(&world);
        show.completes = completes;
        let (way, mode): (fn(&Path), _) = match listed {
            false => (close, 0o640),
            true => (put_list, 0o664),
        };
        way(&show.at(1));
        assert_eq!(show.adopt().unwrap(), 3);
        let private = show.private(1);
        assert_eq!(ino(&private) == ino(&show.at(1)), completes, "{mode:o}");
        assert_eq!(fs::read(private).unwrap(), show.contents[1]);
        assert_eq!(fs::metadata(show.at(1)).unwrap().mode() & 0o777, mode);
    }
}

/// What is downloaded beside it later goes to where the rest of it is.
#[test]
fn handing_over_what_was_missing() {
    let Some(world) = World::new() else { return };
    let show = three(&world);
    fs::remove_file(show.at(1)).unwrap();
    assert_eq!(show.adopt().unwrap(), 2);
    put(&show.private(1), "the rest", ENGINE.0, 0o664);
    let top = ino(&world.home("alice").join("Show"));
    let hand_over = |already| {
        let below = NAMES.map(|name| Path::new(name).strip_prefix("Show").unwrap());
        let parts = below.map(|below| Handed {
            below,
            empty: false,
        });
        let mut how = HandOver {
            top: OsStr::new("Show"),
            parts: Some(&parts),
            owners: &[ENGINE.0],
            known: &|_| false,
            to: (ALICE, GROUP),
            already,
            made: &mut |_| Ok(()),
            go_on: &mut || true,
        };
        let to = Dir::open(&world.home("alice")).unwrap();
        Dir::open(&world.work())
            .unwrap()
            .hand_over(&to, "Show", &mut how)
    };
    assert!(hand_over(Already::Earlier(Some(top))).unwrap().is_empty());
    for i in 0..3 {
        let there = fs::metadata(show.at(i)).unwrap();
        assert_eq!((there.uid(), there.nlink()), (ALICE, 2), "{i}");
        assert_eq!(there.ino(), ino(&show.private(i)));
    }
    assert_eq!(fs::read(show.at(1)).unwrap(), b"the rest");
    // What she has removed since does not come back
    fs::remove_file(show.at(0)).unwrap();
    assert!(hand_over(Already::Earlier(Some(top))).unwrap().is_empty());
    assert!(!there(&show.at(0)));
}

#[test]
fn only_plain_files_of_the_owner_are_taken_over() {
    let Some(world) = World::new() else { return };
    let changes: [(_, Act); 9] = [
        ("somebody else's", |file| give(file, BOB)),
        ("root's", |file| give(file, 0)),
        ("another name", |file| {
            fs::hard_link(file, file.with_extension("too")).unwrap();
        }),
        ("too large", |file| {
            let file = fs::File::options().append(true).open(file).unwrap();
            file.set_len(file.metadata().unwrap().len() + 1).unwrap();
        }),
        ("a link", |file| {
            fs::rename(file, file.with_extension("real")).unwrap();
            symlink(file.with_extension("real"), file).unwrap();
        }),
        ("a link to nothing", |file| {
            fs::remove_file(file).unwrap();
            symlink("nothing", file).unwrap();
        }),
        ("a folder", |file| {
            fs::remove_file(file).unwrap();
            folder(file, ALICE, 0o755);
        }),
        ("a pipe", |file| {
            fs::remove_file(file).unwrap();
            assert!(Command::new("mkfifo").arg(file).status().unwrap().success());
        }),
        ("a link on the way", |file| {
            let folder = file.parent().unwrap();
            fs::rename(folder, folder.with_extension("real")).unwrap();
            symlink(folder.with_extension("real"), folder).unwrap();
        }),
    ];
    for (what, change) in changes {
        for i in 0..3 {
            let show = three(&world);
            change(&show.at(i));
            println!("{what}, {i}");
            show.refused("Unfit");
        }
    }
    world.intact("");

    // An administrator's task: also what an older version left as root's
    let mut show = three(&world);
    show.owners = vec![ALICE, 0];
    give(&show.at(1), 0);
    assert_eq!(show.adopt().unwrap(), 3);
}

#[test]
fn files_that_are_not_wanted_are_only_read() {
    let Some(world) = World::new() else { return };
    let mut show = three(&world);
    show.parts[1].wanted = false;
    assert_eq!(show.adopt().unwrap(), 2);
    assert_eq!(show.taken(), [0, 2]);

    // It says something about its neighbours, whose pieces it shares
    let mut show = three(&world);
    show.parts[1].wanted = false;
    show.lay_as(1, &[9; 40]);
    show.refused("Differs");
    // If it is a file at all
    for change in [
        |file: &Path| give(file, BOB),
        |file: &Path| {
            fs::remove_file(file).unwrap();
            folder(file, ALICE, 0o755);
        },
    ] {
        let mut show = three(&world);
        show.parts[1].wanted = false;
        change(&show.at(1));
        assert_eq!(show.adopt().unwrap(), 2);
        assert_eq!(show.taken(), [0, 2]);
    }
    let mut show = three(&world);
    show.parts.iter_mut().for_each(|part| part.wanted = false);
    show.refused("Nothing");
}

#[test]
fn what_the_engine_has_already() {
    let Some(world) = World::new() else { return };
    // A copy of its own is what it goes on with, whatever Alice has
    let show = three(&world);
    show.lay_as(1, &[9; 40]);
    put(&show.private(1), "its own", ENGINE.0, 0o600);
    // Its neighbours cannot be read to their ends without it
    assert_eq!(show.adopt().unwrap(), 2);
    assert_eq!(fs::read(show.private(1)).unwrap(), b"its own");

    // Linked by a run that was cut off, or handed over earlier: not read
    // again, whatever she did to it
    for (from, new) in [("", 2), ("seed", 3)] {
        let show = three(&world);
        let copy = world.work().with_extension(from).join(NAMES[1]);
        fs::create_dir_all(copy.parent().unwrap()).unwrap();
        fs::hard_link(show.at(1), &copy).unwrap();
        assert_eq!(show.adopt().unwrap(), new, "{from}");
        assert_eq!(show.taken(), [0, 1, 2], "{from}");
        // With yet another name it is not that any more
        fs::remove_dir_all(world.work()).unwrap();
        folder(&world.work(), 0, 0o700);
        fs::hard_link(show.at(1), world.home("alice").join("more")).unwrap();
        show.refused("Unfit");
        fs::remove_file(world.home("alice").join("more")).unwrap();
        let _ = fs::remove_dir_all(world.work().with_extension("seed"));
    }
}

#[test]
fn padding_and_what_a_check_may_cost() {
    let Some(world) = World::new() else { return };
    let padded = |world| {
        let (a, b) = (film(25), film(38));
        let files: [(&str, &[u8]); 4] = [
            (NAMES[0], &a),
            ("Show/.pad/5", &[0; 5]),
            ("Show/empty", &[]),
            (NAMES[1], &b),
        ];
        let mut show = Show::new(world, 10, &files);
        show.parts[1].is_padding = true;
        fs::remove_file(show.at(1)).unwrap();
        show
    };
    // The padding is not a file, even if there is one
    let show = padded(&world);
    assert_eq!(show.adopt().unwrap(), 2);
    assert_eq!(show.taken(), [0, 3]);
    let show = padded(&world);
    show.lay_as(1, b"other");
    assert_eq!(show.adopt().unwrap(), 2);

    let budgets: [fn(&mut Budget); 3] = [
        |budget| budget.bytes = 59,
        |budget| budget.opens = 3,
        |budget| budget.time = Duration::ZERO,
    ];
    for less in budgets {
        let mut show = three(&world);
        less(&mut show.budget);
        show.refused("TooMuch");
    }
    // No piece is read twice, though the files share some
    let mut show = three(&world);
    show.budget.bytes = 100;
    assert_eq!(show.adopt().unwrap(), 3);
    // It can be stopped at any time
    let mut asked = 0_u32;
    loop {
        let mut show = three(&world);
        let left = Cell::new(asked);
        show.go_on = Box::new(move || left.replace(left.get().saturating_sub(1)) > 0);
        if show.adopt().is_ok() {
            break;
        }
        show.refused("Stopped");
        asked += 1;
    }
    assert!(asked > 20, "{asked}");
}

/// The text of a torrent of these files, and its contents.
pub fn torrent(piece_length: usize, files: &[(&str, &[u8])]) -> Torrent {
    let mut out = b"d4:infod5:filesl".to_vec();
    for (path, content) in files {
        out.extend(format!("d6:lengthi{}e4:pathl", content.len()).bytes());
        for name in path.split('/') {
            out.extend(format!("{}:{name}", name.len()).bytes());
        }
        out.extend(b"ee");
    }
    let all = files.iter().flat_map(|(_, content)| content.to_vec());
    let pieces = Vec::from_iter(all)
        .chunks(piece_length)
        .fold(Vec::new(), |mut all, piece| {
            all.extend(Sha1::digest(piece));
            all
        });
    out.extend(
        format!(
            "e4:name4:Show12:piece lengthi{piece_length}e6:pieces{}:",
            pieces.len()
        )
        .bytes(),
    );
    out.extend(pieces);
    out.extend(b"ee");
    Torrent::parse(out).unwrap()
}

/// As a task asks for it.
#[test]
fn the_data_of_a_task() {
    let Some(world) = World::new() else { return };
    let (a, b) = (film(25), film(38));
    let torrent = torrent(10, &[("a.mkv", &a), ("sub/b.mkv", &b)]);
    let mut job = Job::torrent("alice", &world.home("alice"), "Show", &["Show/a.mkv"]);
    job.prepared(&world);
    let adopt = |owner, to: &Path, wants: &dyn Fn(usize) -> bool| {
        adopt(&Wanted {
            torrent: &torrent,
            wants,
            work: Path::new(&job.task.work_dir),
            to,
            root: "Show (1)",
            owner,
            engine: ENGINE,
            knows: &|_| Known::Complete,
            has_copy: &|_, _| false,
            copies: &|_| Ok(()),
            go_on: &|| true,
        })
    };
    let home = world.home("alice");
    let shown = home.join("Show (1)");
    assert!(matches!(
        adopt(ALICE, &home, &|_| true),
        Err(NotAdopted::Nothing)
    ));
    folder(&shown.join("sub"), ALICE, 0o755);
    for (path, content) in [("a.mkv", &a), ("sub/b.mkv", &b)] {
        fs::write(shown.join(path), content).unwrap();
        give(&shown.join(path), ALICE);
    }
    assert!(matches!(
        adopt(BOB, &home, &|_| true),
        Err(NotAdopted::Unfit(_))
    ));
    assert_eq!(adopt(ALICE, &home, &|index| index == 1).unwrap(), 1);
    let private = Path::new(&job.task.work_dir).join("Show");
    assert_eq!(names(&private), set(["sub"]));
    // No account is named: that of the folder, or root
    give(&shown.join("a.mkv"), 0);
    assert!(matches!(
        adopt(ALICE, &home, &|_| true),
        Err(NotAdopted::Unfit(_))
    ));
    assert_eq!(adopt(0, &home, &|_| true).unwrap(), 1);
    assert_eq!(adopt(0, &home, &|_| true).unwrap(), 0, "it has them");
    assert_eq!(ino(&private.join("a.mkv")), ino(&shown.join("a.mkv")));

    // Only root's own links lead there
    symlink(&home, world.home("bob").join("hers")).unwrap();
    let hers = world.home("bob").join("hers");
    assert!(matches!(
        adopt(ALICE, &hers, &|_| true),
        Err(NotAdopted::Folder(_))
    ));
    assert!(matches!(
        adopt(ALICE, &world.media(), &|_| true),
        Err(NotAdopted::OtherVolume)
    ));
}

/// Names from a torrent lead nowhere else.
#[test]
fn names_that_lead_elsewhere() {
    let Some(world) = World::new() else { return };
    for path in [
        "Show/../../bob/secret",
        "/etc/passwd",
        "Other/a.mkv",
        "Show/./../x",
    ] {
        let mut show = three(&world);
        show.parts[1].path = PathBuf::from(path);
        assert_eq!(show.adopt().unwrap(), 2, "{path}");
    }
    let mut show = three(&world);
    for root in ["..", ".", "", "a/b", "/etc"] {
        show.root = root;
        let error = show.adopt().unwrap_err();
        assert!(matches!(error, NotAdopted::Folder(_)), "{root}: {error:?}");
    }
    world.intact("");
}

/// Between any two steps somebody does something to a file: then it is not
/// taken over, and neither are the others.
#[test]
fn whoever_is_quick_gains_nothing() {
    let Some(world) = World::new() else { return };
    let acts: [(_, ActAt); 7] = [
        ("written", |file, _| {
            let file = fs::File::options().write(true).open(file).unwrap();
            file.write_all_at(b"!", 3).unwrap();
        }),
        ("replaced by the same", |file, _| {
            let content = fs::read(file).unwrap();
            fs::remove_file(file).unwrap();
            fs::write(file, content).unwrap();
            give(file, ALICE);
        }),
        ("replaced by Bob's", |file, home| {
            fs::remove_file(file).unwrap();
            fs::hard_link(home.join("../../bob/secret"), file).unwrap();
        }),
        ("a link to Bob's", |file, home| {
            fs::remove_file(file).unwrap();
            symlink(home.join("../../bob/secret"), file).unwrap();
        }),
        ("given away", |file, _| give(file, BOB)),
        ("another name", |file, _| {
            fs::hard_link(file, file.with_extension("too")).unwrap();
        }),
        ("the folder is a link", |file, _| {
            let folder = file.parent().unwrap();
            let aside = folder.with_extension("aside");
            fs::rename(folder, &aside).unwrap();
            symlink(&aside, folder).unwrap();
        }),
    ];
    for (what, act) in acts {
        for i in 0..3 {
            let count = at_moments(|_| {}, || three(&world).adopt().unwrap()).1;
            let mut taken = 0;
            for n in 0..count {
                let show = three(&world);
                let (file, home) = (show.at(i), world.home("alice"));
                let original = ino(&file);
                let (result, _) = acting(n, move || act(&file, &home), || show.adopt());
                let private = show.private(i);
                if result.is_ok() {
                    // It was done when the file had its other name already, or
                    // before anybody had looked at it
                    let original = if n <= i { ino(&show.at(i)) } else { original };
                    assert_eq!(ino(&private), original, "{what}, {i}, {n}");
                    taken += 1;
                } else {
                    for i in 0..3 {
                        assert!(!there(&show.private(i)), "{what}, {i}, {n}");
                    }
                }
                let context = format!("{what}, {i}, {n}");
                assert!(
                    !there(&private) || uid(&private) != BOB || what == "given away",
                    "{context}"
                );
            }
            assert!(taken < count, "{what}, {i}");
        }
        world.intact(what);
    }
}

/// The same while it is copied: what the engine gets is what was looked at.
#[test]
fn whoever_is_quick_changes_no_copy() {
    let Some(world) = World::new() else { return };
    let short = || {
        let mut show = three(&world);
        show.completes = false;
        show.lay_as(1, &show.contents[1][..35]);
        // The clock of a file system goes in steps, and within one nothing shows
        // that a file has changed. The engine checks what it gets once more
        sleep(Duration::from_millis(12));
        show
    };
    let acts: [(_, ActAt); 5] = [
        ("written", |file, _| {
            let file = fs::File::options().write(true).open(file).unwrap();
            file.write_all_at(b"!", 7).unwrap();
        }),
        ("cut off", |file, _| {
            let file = fs::File::options().write(true).open(file).unwrap();
            file.set_len(6).unwrap();
        }),
        ("a link to Bob's", |file, home| {
            fs::remove_file(file).unwrap();
            symlink(home.join("../../bob/secret"), file).unwrap();
        }),
        ("Bob's", |file, home| {
            fs::remove_file(file).unwrap();
            fs::hard_link(home.join("../../bob/secret"), file).unwrap();
        }),
        ("given away", |file, _| give(file, BOB)),
    ];
    for (what, act) in acts {
        let (_, count) = at_moments(|_| {}, || short().adopt().unwrap());
        let mut seen = [0; 2];
        for n in 0..count {
            let show = short();
            let (file, home) = (show.at(1), world.home("alice"));
            let (result, _) = acting(n, move || act(&file, &home), || show.adopt());
            let private = names(&world.work());
            seen[usize::from(result.is_ok())] += 1;
            if result.is_ok() {
                assert_eq!(private, set(["Show"]), "{what}, {n}");
                let copy = fs::read(show.private(1)).unwrap();
                assert!(show.contents[1].starts_with(&copy), "{what}, {n}");
                assert_eq!(uid(&show.private(1)), ENGINE.0, "{what}, {n}");
            } else {
                assert!(!private.contains(".dc-copy"), "{what}, {n}");
                (0..3).for_each(|i| assert!(!there(&show.private(i)), "{what}, {n}"));
            }
        }
        assert!(seen[0] > 2 && seen[1] > 0, "{what}: {seen:?}");
        world.intact(what);
    }
}

/// The right data is there only while it is read. Of the files themselves
/// nothing shows that their folder has been another one.
#[test]
fn a_folder_that_is_there_for_a_while() {
    let Some(world) = World::new() else { return };
    let wrong = |world| {
        let show = three(world);
        let home = show.world.home("alice");
        fs::rename(home.join("Show"), home.join("right")).unwrap();
        (0..3).for_each(|i| show.lay_as(i, &vec![9; show.contents[i].len()]));
        show
    };
    let count = at_moments(|_| {}, || three(&world).adopt().unwrap()).1;
    let mut taken = 0;
    for from in 0..count {
        for to in from + 1..=count {
            let show = wrong(&world);
            let home = world.home("alice");
            let act = move |n| {
                let swap = |a: &str, b: &str| fs::rename(home.join(a), home.join(b)).unwrap();
                if n == from {
                    swap("Show", "wrong");
                    swap("right", "Show");
                } else if n == to {
                    swap("Show", "right");
                    swap("wrong", "Show");
                }
            };
            let result = at_moments(act, || show.adopt()).0;
            for i in 0..3 {
                let private = fs::read(show.private(i));
                assert_eq!(private.is_ok(), result.is_ok(), "{from}, {to}");
                assert!(private.is_err() || private.unwrap() == show.contents[i]);
            }
            taken += usize::from(result.is_ok());
        }
    }
    // Only when it was there from the first look to the last
    assert!(taken > 0 && taken < count, "{taken}");
}

/// The answer of a version that reads everything into the memory.
#[test]
fn like_the_simple_way() {
    let Some(world) = World::new() else { return };
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut below = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let mut seen = [0; 3];
    for case in 0..4000 {
        let names = Vec::from_iter((0..1 + below(6)).map(|i| format!("Show/{i}")));
        let contents = Vec::from_iter(names.iter().map(|_| {
            let kinds = 1 + below(3);
            let len = [0, 1, below(12), below(40)][below(4)];
            Vec::from_iter((0..len).map(|_| below(kinds) as u8))
        }));
        let files = names.iter().map(|name| &**name);
        let files = Vec::from_iter(files.zip(contents.iter().map(|content| &**content)));
        let mut show = Show::new(&world, 1 + below(16), &files);
        // What is there of each
        let mut present = Vec::new();
        for i in 0..files.len() {
            show.parts[i].wanted = below(5) > 0;
            show.parts[i].is_padding = below(8) == 0;
            if show.parts[i].is_padding {
                show.contents[i].fill(0);
            }
            let mut has = Some(show.contents[i].clone());
            match below(12) {
                0 | 1 => has = None,
                2 | 3 => has.as_mut().unwrap().truncate(below(40)),
                4 if !contents[i].is_empty() => {
                    let at = below(contents[i].len());
                    has.as_mut().unwrap()[at] ^= 1;
                }
                _ => {}
            }
            match &has {
                Some(content) => show.lay_as(i, content),
                None => fs::remove_file(show.at(i)).unwrap(),
            }
            present.push(has);
        }
        show.hash();

        let places =
            (0..files.len()).flat_map(|i| (0..show.contents[i].len()).map(move |at| (i, at)));
        let places = Vec::from_iter(places);
        let is_wanted = |i: usize| show.parts[i].wanted && !show.parts[i].is_padding;
        let mut told = vec![false; files.len()];
        let mut differs = false;
        for piece in places.chunks(show.piece_length) {
            let bytes = piece.iter().map(|(i, at)| match &present[*i] {
                _ if show.parts[*i].is_padding => Some(0),
                Some(content) => content.get(*at).copied(),
                None => None,
            });
            let Some(bytes) = bytes.collect::<Option<Vec<u8>>>() else {
                continue;
            };
            let right = Vec::from_iter(piece.iter().map(|(i, at)| show.contents[*i][*at]));
            let wanted = piece.iter().map(|(i, _)| *i).filter(|i| is_wanted(*i));
            for i in wanted {
                differs |= bytes != right;
                told[i] |= bytes.iter().any(|byte| *byte != bytes[0]);
            }
        }
        let expected = Vec::from_iter((0..files.len()).filter(|i| told[*i]));

        let result = show.adopt();
        if differs {
            assert!(
                matches!(result, Err(NotAdopted::Differs(_))),
                "{case}: {result:?}"
            );
            assert_eq!(show.taken(), [0_usize; 0], "{case}");
            seen[0] += 1;
        } else if expected.is_empty() {
            let is_none = matches!(result, Err(NotAdopted::Unknown | NotAdopted::Nothing));
            assert!(is_none, "{case}: {result:?}");
            seen[1] += 1;
        } else {
            assert_eq!(result.unwrap(), expected.len(), "{case}");
            assert_eq!(show.taken(), expected, "{case}");
            seen[2] += 1;
        }
    }
    assert!(seen.iter().all(|count| *count > 300), "{seen:?}");
}
