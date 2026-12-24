//! What the list of a busy NAS costs: `--ignored --nocapture a_list_of_tasks`.

use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::Instant;

use dcd_compat::json;

use super::world::files;
use crate::plan::in_order;
use crate::queue::ranks;
use crate::state::{Kind, State};
use crate::task::Task;

/// Bounds no time, as that depends on the machine; it prints what each step
/// takes for 500 tasks.
#[test]
#[ignore = "measures"]
fn a_list_of_tasks() {
    let etc = std::env::temp_dir().join(format!("dcd-cost-{}", std::process::id()));
    let volume = Path::new("/share/CACHEDEV1_DATA");
    let names = Vec::from_iter((0..18).map(|n| format!("Share {n}")));
    let shares: Vec<(&str, PathBuf)> = names
        .iter()
        .map(|name| (&**name, volume.join(name)))
        .collect();
    let accounts = "admin:x:0:0::/root:/bin/sh\n";
    let files = files(&etc, accounts, &shares, volume);
    let task = |n: usize| {
        let hash = format!("{n:040x}");
        let host = "http://files.example";
        Task {
            source: format!("{host}/f/1073741824/file-{n:03}.bin?bps=65536"),
            name: format!("file-{n:03}.bin"),
            kind: Kind::Http,
            state: State::Queued,
            position: n as i64,
            temp_dir: "/share/CACHEDEV1_DATA/Share 7/downloads".to_owned(),
            work_dir: format!("/share/CACHEDEV1_DATA/@DownloadCenterTemp/{hash}"),
            owner: "admin".to_owned(),
            hash,
            ..Task::default()
        }
    };
    let tasks = Vec::from_iter((0..500).map(task));

    let time = |what: &str, step: &mut dyn FnMut()| {
        step();
        let since = Instant::now();
        (0..50).for_each(|_| step());
        println!("{what}: {:.2} ms", since.elapsed().as_secs_f64() * 20.0);
    };
    let still = files.at_this_moment();
    let folder = |path: &str| still.shown_folder("admin", Path::new(path));
    let queue = in_order(&tasks);
    time("order", &mut || drop(black_box(in_order(&tasks))));
    time("ranks", &mut || drop(black_box(ranks(&queue))));
    time("a folder in a share", &mut || {
        for task in &tasks {
            black_box(folder(&task.temp_dir));
        }
    });
    time("a private folder", &mut || {
        for task in &tasks {
            black_box(folder(&task.work_dir));
        }
    });
    time("sources", &mut || {
        for task in &tasks {
            black_box(task.shown_source());
        }
    });
    time("answers without folders", &mut || {
        for task in &tasks {
            black_box(task.answer(str::to_owned));
        }
    });
    let answers = Vec::from_iter(tasks.iter().map(|task| task.answer(folder)));
    time("answers", &mut || {
        for task in &tasks {
            black_box(task.answer(folder));
        }
    });
    let mut text = Vec::new();
    time("text", &mut || {
        text.clear();
        json::append(&mut text, &answers).unwrap();
    });
    println!("{} bytes", text.len());
    std::fs::remove_dir_all(etc).unwrap();
}
