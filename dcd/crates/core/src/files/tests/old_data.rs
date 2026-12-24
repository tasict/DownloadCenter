//! The folders that older versions and the official package left, from
//! `tests/fixtures/data`.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use dcd_store::Store;

use super::world::{Job, age, files, there, tree, usual_volumes, walk};
use crate::files::nas::text;
use crate::files::{Files, moving, prepare};
use crate::state::{Mover, State};
use crate::step::{Tidy, Unprepared};
use crate::task::Task;

const V1: &str = "/share/CACHEDEV1_DATA";
const V2: &str = "/share/CACHEDEV2_DATA";
const ACCOUNTS: &str = "admin:x:0:0::/root:/bin/sh
alice:x:1002:100::/home:/bin/sh
bob:x:1003:100::/home:/bin/sh
";

struct Set {
    files: Files,
    jobs: Vec<Job>,
}

fn sets() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/data")
}

/// Unpacks a set where it was made.
fn unpack(version: &str) -> Set {
    let archive = sets().join(format!("data-{version}.tar.gz"));
    let done = Command::new("tar")
        .args(["-xpzf", archive.to_str().unwrap(), "-C", "/"])
        .status()
        .unwrap();
    assert!(done.success(), "{} cannot be unpacked", archive.display());
    let etc = std::env::temp_dir().join(format!("dcd-old-{}", std::process::id()));
    let [a, b] = [V1, V2].map(PathBuf::from);
    let shares = [
        ("Download", a.join("Download")),
        ("Public", a.join("Public")),
        ("Web", a.join("Web")),
        ("Media", b.join("Media")),
    ];
    let files = files(&etc, ACCOUNTS, &shares, &a);
    let store = a.join(".qpkg/DownloadCenter/data/dc.db");
    if !store.exists() {
        return Set {
            files,
            jobs: Vec::new(),
        };
    }
    let store = Store::open(&store).unwrap();
    let read = store.read(|db| {
        let mut jobs = Vec::new();
        for row in db.tasks()? {
            let files = db.files(&row.hash)?;
            jobs.push((row, files));
        }
        Ok(jobs)
    });
    let jobs = read.wait().unwrap().into_iter().map(|(row, files)| {
        let task = Task::from_row(row, None);
        let mut job = Job::url(&task.owner, Path::new(&task.temp_dir), &task.name);
        job.task = task;
        job.files = files;
        job
    });
    Set {
        files,
        jobs: jobs.collect(),
    }
}

/// The files on both volumes: owner, size and path, without the package's own
/// and what an engine seeds from.
fn found() -> BTreeSet<String> {
    let mut all = BTreeSet::new();
    for volume in [V1, V2] {
        walk(Path::new(volume), &mut |path, st| {
            if !st.is_dir() {
                let size = if st.is_file() { st.len() } else { 0 };
                all.insert(format!("{} {size} {}", st.uid(), path.display()));
            }
        });
    }
    all.retain(|line| is_data(line));
    all
}

fn is_data(line: &str) -> bool {
    !["/.qpkg/", "/.torrent/", ".seed/"]
        .iter()
        .any(|own| line.contains(own))
}

/// The same from what 1.5.1 made of the set, before anything went on.
fn result(version: &str) -> BTreeSet<String> {
    let result = sets().join(format!("{version}.txt"));
    let result = fs::read_to_string(result).unwrap();
    let lines = result
        .lines()
        .skip_while(|line| !line.starts_with("## files:"));
    let lines = lines.skip(1).take_while(|line| !line.starts_with("## "));
    let mut all = BTreeSet::new();
    for line in lines {
        let mut words = line.splitn(4, ' ');
        let kind = words.next().unwrap();
        let (_, owner) = (words.next(), words.next().unwrap());
        let uid = owner.split(':').next().unwrap();
        let rest = words.next().unwrap();
        if kind == "file" {
            // The size of an engine's own file is not told
            let sized = rest.rsplit_once(" bytes ").map_or(rest, |(rest, _)| rest);
            let (path, size) = sized.rsplit_once(' ').unwrap_or((rest, "0"));
            all.insert(format!("{uid} {size} {path}"));
        } else if kind == "link" {
            all.insert(format!("{uid} 0 {}", rest.split(" -> ").next().unwrap()));
        }
    }
    all.retain(|line| is_data(line));
    all
}

/// Files that end up elsewhere than with 1.5.1, `+` here and `-` there, by the
/// ends of their paths.
fn differences(version: &str) -> Vec<&'static str> {
    // Its engines went on with these, or finished them
    let engines = &[
        "+/url-old-move.bin",
        "-Media/url-old-move.bin",
        "-/bt-seed-gone/a.txt",
    ];
    // It could not take these to another volume
    let far = &[
        "+CACHEDEV2_DATA/@DownloadCenterTemp/9ccc593c4a8e9e6f20b26b9097a2ab2dbbea5258/url-down-move.bin",
        "+CACHEDEV2_DATA/@DownloadCenterTemp/9ccc593c4a8e9e6f20b26b9097a2ab2dbbea5258/.url-down-move.bin.dcdl",
        "+CACHEDEV2_DATA/@DownloadCenterTemp/827280f4fe43a480f8d66cae6c2fce878b064fb7/url-old-move.bin",
        "-Download/@DownloadCenterTemp/9ccc593c4a8e9e6f20b26b9097a2ab2dbbea5258/url-down-move.bin",
        "-Download/@DownloadCenterTemp/9ccc593c4a8e9e6f20b26b9097a2ab2dbbea5258/.url-down-move.bin.dcdl",
        "-Download/@DownloadCenterTemp/827280f4fe43a480f8d66cae6c2fce878b064fb7/url-old-move.bin",
    ];
    // It deleted what others had put into the folder of a task
    let others = &[
        "+/hers.txt",
        "+/919174b1c3a6f1314aeef693271cd77075115bda/link",
    ];
    // It swept folders in the shares that everybody can read as well, which can
    // be anybody's data under that name
    let open = &["+Download/@DownloadCenterTemp/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/rest.bin"];
    match version {
        "0.9.1" => {
            let aria2 = &[
                "+/url-aria2.bin",
                "+/url-aria2.bin.aria2",
                "-Download/url-aria2.bin",
            ];
            // Its engine worked in the folder of the official package
            let copied = &[
                "+@DownloadCenterTemp/cf03fa40996df83b40cbcecd161e343ce8e878ae/official-half/a.txt",
                "+@DownloadCenterTemp/cf03fa40996df83b40cbcecd161e343ce8e878ae/official-half/b.txt",
            ];
            [&far[..], open, others, aria2, copied].concat()
        }
        // A second name for a file somebody else has
        "1.3.0" => [&far[..], open, others, &["+/bt-down-alice/a.txt"]].concat(),
        _ => engines.to_vec(),
    }
}

/// As the coordinator does with imported torrents of 0.9.x when it starts.
fn go_on_in_official_folder(task: &mut Task) {
    if task.options.official && task.work_dir.is_empty() {
        task.work_dir = std::mem::replace(&mut task.temp_dir, format!("{V1}/Download"));
    }
}

/// Everything is where 1.5.1 takes it, and nothing that others put there is
/// touched.
#[test]
fn it_ends_where_1_5_1_has_it() {
    for version in ["0.9.1", "1.3.0", "1.4.5", "1.5.1"] {
        let Some(_volumes) = usual_volumes() else {
            return;
        };
        let mut set = unpack(version);
        let nas = set.files.nas();
        let mut known = BTreeSet::new();
        let mut seeding = Vec::new();
        for job in &mut set.jobs {
            go_on_in_official_folder(&mut job.task);
            known.insert(job.task.hash.clone());
            let name = job.task.name.clone();
            let is_seeding = matches!(job.task.state, State::Seeding) || name == "bt-seed-pause";
            if is_seeding && !job.task.data_path.is_empty() {
                // The engine takes over its data then, which adds another name
                seeding.push(format!("/{}/", job.task.hash));
            }
            match &job.task.state {
                State::Failed(_) => {}
                State::Done => {
                    // `.parts` beside the data
                    let folder = job.task.save_dir().to_owned();
                    job.tidy(&Tidy::PartFiles(vec![folder]));
                }
                State::Moving(Mover::Files(_)) => {
                    let result = job.about(|subject| moving::deliver(&nas, subject));
                    let missing = result.is_err_and(|error| error.missing);
                    assert_eq!(missing, name == "url-lost.bin", "{version}: {name}");
                }
                State::Seeding if !job.task.move_dir.is_empty() && job.task.work_dir.is_empty() => {
                    // Its seeding ends, and its data moves
                    job.moving();
                    let result = job.about(|subject| moving::deliver(&nas, subject));
                    let at = Path::new(&job.task.move_dir).join(&name);
                    assert_eq!(result.unwrap(), at.to_str().unwrap(), "{version}");
                }
                _ => {
                    let result = job.about(|subject| prepare::prepare(&nas, subject));
                    let is_link = result.is_err_and(
                        |why| matches!(why, Unprepared::Other(why) if why.contains("by a link")),
                    );
                    assert_eq!(is_link, name == "url-linked-alice.bin", "{version}: {name}");
                }
            }
        }
        for base in [V1.to_owned(), format!("{V1}/Download")] {
            // Of no task, and not changed for a while: unpacking did that
            let left = Path::new(&base)
                .join("@DownloadCenterTemp")
                .join("a".repeat(40));
            if left.exists() {
                if base == V1 {
                    // As versions since 1.4 make them
                    fs::set_permissions(&left, fs::Permissions::from_mode(0o700)).unwrap();
                }
                age(&left, 10);
            }
        }
        set.files.sweep_folders(&known);

        let [ours, theirs] = [found(), result(version)].map(|mut files| {
            files.retain(|line| !seeding.iter().any(|work| line.contains(work)));
            files
        });
        let here = ours.difference(&theirs).map(|line| format!("+{line}"));
        let there = theirs.difference(&ours).map(|line| format!("-{line}"));
        let mut different: Vec<String> = here.chain(there).collect();
        let is = |line: &str, known: &str| line[..1] == known[..1] && line.ends_with(&known[1..]);
        for known in differences(version) {
            let at = different.iter().position(|line| is(line, known));
            let at = at.unwrap_or_else(|| panic!("{version}: no {known}: {different:#?}"));
            different.remove(at);
        }
        assert_eq!(different, [""; 0], "{version}");
    }
}

/// Unfinished tasks of the official package, as they are imported. It keeps its
/// data until they are complete.
#[test]
fn official_tasks() {
    let Some(_volumes) = usual_volumes() else {
        return;
    };
    let set = unpack("official");
    let nas = set.files.nas();
    let temp = Path::new(V1).join("Download/@DownloadStationTempFiles/admin");
    let download = Path::new(V1).join("Download");
    let part = temp.join("official-part.bin.2121212121212121212121212121212121212121");
    let picked = temp.join("official-picked.torrent.2fa6f2b39d9c66806661dfb9ba6c9e0ba326ab21");
    let mut url = Job::url("admin", &download, "official-part.bin");
    url.task.work_dir = text(&part);
    let files = ["official-picked/a.txt", "official-picked/b.txt"];
    let mut far = Job::torrent("admin", &download, "official-picked", &files);
    far = far.moved_to(&Path::new(V2).join("Media"));
    far.task.work_dir = text(&picked);
    // Its folder was already gone
    let mut gone = Job::url("admin", &download, "official-bad.bin");
    gone.task.work_dir = text(temp.join("official-bad.bin.1"));
    let before = tree(&temp);
    for job in [&mut url, &mut far, &mut gone] {
        job.task.options.official = true;
    }
    let prepared = |job: &Job| job.about(|subject| prepare::prepare(&nas, subject));
    assert_eq!(prepared(&gone), Err(Unprepared::NoOfficialFolder));
    assert_eq!(prepared(&url).unwrap().work_dir, text(&part));
    let places = prepared(&far).unwrap();
    assert!(places.work_dir.starts_with(V2) && places.check);
    let copy = Path::new(&places.work_dir).join("official-picked/b.txt");
    assert_eq!(fs::metadata(copy).unwrap().len(), 40_000);
    assert_eq!(tree(&temp), before);
    // Complete now
    url.moving();
    let path = url.about(|subject| moving::deliver(&nas, subject)).unwrap();
    assert_eq!(path, text(download.join("official-part.bin")));
    assert!(there(&part) && there(&picked));
    assert!(!there(&part.join("official-part.bin")));
}
