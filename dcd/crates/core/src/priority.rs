//! The priority a torrent's main video gets without being asked for.

use std::collections::BTreeMap;

/// Priorities as they are stored: by the index of the file, as text.
pub type Priorities = BTreeMap<String, i64>;

const HIGH: i64 = 7;
/// The default of libtorrent, written down so that the list of files shows
/// what the engine does.
const MEDIUM: i64 = 4;

/// What the add window's "Only videos" takes for one.
const VIDEOS: [&str; 9] = [
    "mp4", "mkv", "avi", "mov", "m4v", "webm", "ts", "wmv", "flv",
];

/// A file of a torrent.
#[derive(Clone, Copy, Debug)]
pub struct Candidate<'a> {
    pub index: i64,
    pub path: &'a str,
    pub size: i64,
    pub wanted: bool,
    pub pad: bool,
}

impl<'a> From<&'a dcd_engine::File> for Candidate<'a> {
    fn from(file: &'a dcd_engine::File) -> Candidate<'a> {
        Candidate {
            index: file.index,
            path: &file.path,
            size: file.size,
            wanted: file.selected,
            pad: file.pad,
        }
    }
}

/// The file a torrent is most likely added for: the largest video, the one
/// with the lowest index when several are as large. `None` when fewer than two
/// files are to be downloaded.
pub fn main_video<'a>(files: &[Candidate<'a>]) -> Option<Candidate<'a>> {
    let wanted = || files.iter().filter(|file| file.wanted && !file.pad);
    if wanted().count() < 2 {
        return None;
    }
    let videos = wanted().filter(|file| is_video(file.path));
    videos.min_by_key(|file| (-file.size, file.index)).copied()
}

fn is_video(path: &str) -> bool {
    let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
    name.rsplit_once('.').is_some_and(|(_, extension)| {
        VIDEOS
            .iter()
            .any(|video| extension.eq_ignore_ascii_case(video))
    })
}

/// High priority for the main video and medium for the others. `None` when
/// there is no main video.
pub fn automatic<'a>(files: &[Candidate<'a>]) -> Option<(Priorities, Candidate<'a>)> {
    let main = main_video(files)?;
    let wanted = files.iter().filter(|file| file.wanted && !file.pad);
    let priorities = wanted
        .map(|file| {
            let priority = if file.index == main.index {
                HIGH
            } else {
                MEDIUM
            };
            (file.index.to_string(), priority)
        })
        .collect();
    Some((priorities, main))
}

/// Stored priorities as an engine takes them.
pub fn by_index(priorities: &Priorities) -> BTreeMap<i64, i64> {
    priorities
        .iter()
        .filter_map(|(index, p)| Some((index.parse().ok()?, *p)))
        .collect()
}
