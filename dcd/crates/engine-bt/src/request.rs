//! What dc-bt is asked for, from what the rest of the daemon says.

use std::borrow::Cow;
use std::collections::BTreeMap;

use dcd_engine::{Add, Error, Folder};
use dcd_torrent::Torrent;

use crate::wire::{FASTEST, Goal, LARGEST_NUMBER, NewTorrent, Resume, Summary};

/// The priority of a file nobody chose one for.
const ORDINARY: u8 = b'4';
const NOT_WANTED: u8 = b'0';
const HIGHEST: i64 = 7;
/// Connections of one torrent.
const MOST_CONNECTIONS: i64 = 65535;

/// What dcd knows of a torrent without dc-bt: its words, and what dc-bt has to
/// find in it as well.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Facts {
    pub name: String,
    pub comment: String,
    files: u64,
    size: i128,
    pieces: u64,
    piece_length: i64,
    /// The files that only fill up a piece.
    padding: Vec<usize>,
}

impl Facts {
    pub fn of(torrent: &Torrent) -> Facts {
        let piece_length = torrent.piece_length();
        // Without hashes for all of it each file has pieces of its own
        let own = |size: i64| match piece_length {
            ..=0 => 0,
            length => size.max(0).cast_unsigned().div_ceil(length.cast_unsigned()),
        };
        let files = || torrent.files();
        Facts {
            name: torrent.name().to_owned(),
            comment: torrent.comment().to_owned(),
            files: files().len() as u64,
            size: files().map(|file| i128::from(file.size)).sum(),
            pieces: match torrent.pieces() {
                Some(hashes) => hashes.len() as u64 / 20,
                None => files().map(|file| own(file.size)).sum(),
            },
            piece_length,
            padding: files()
                .filter(|file| file.is_padding)
                .map(|file| file.index)
                .collect(),
        }
    }

    /// Whether dc-bt has read the same torrent. It can be made so that two
    /// programs read it differently.
    pub fn fit(&self, read: &Summary) -> bool {
        (self.files, self.pieces) == (read.files, read.pieces)
            && self.size == i128::from(read.size)
            && i128::from(self.piece_length) == i128::from(read.piece_length)
    }

    /// The choice of files, with one digit for each. `None` for `select` is all
    /// of them.
    ///
    /// The levels count only when the user chose some (high, normal and low are
    /// 7, 4 and 1). A plain "download" is 1 for every file, and means the
    /// ordinary priority.
    pub fn choice(
        &self,
        select: Option<&[i64]>,
        levels: &BTreeMap<i64, i64>,
    ) -> Result<Choice, Error> {
        let count = usize::try_from(self.files).unwrap_or(0);
        let rest = if select.is_some() {
            NOT_WANTED
        } else {
            ORDINARY
        };
        let mut digits = vec![rest; count];
        let mut set = |file: i64, digit: u8| {
            let file = usize::try_from(file).ok();
            if let Some(place) = file.and_then(|file| digits.get_mut(file)) {
                *place = digit;
            }
        };
        for file in select.unwrap_or_default() {
            set(*file, ORDINARY);
        }
        if levels.values().any(|level| *level > 1) {
            for (file, level) in levels {
                if let Ok(level @ 1..) = u8::try_from((*level).min(HIGHEST)) {
                    set(*file, b'0' + level);
                }
            }
        }
        // With the data beside it, where that is wanted
        for file in &self.padding {
            digits[*file] = NOT_WANTED;
        }
        if digits.iter().all(|digit| *digit == NOT_WANTED) {
            // It would be complete with nothing
            return Err(Error::Other(
                "at least one file must be selected".to_owned(),
            ));
        }
        Ok(Choice {
            digits: digits.into_iter().map(char::from).collect(),
        })
    }

    /// What there is to know from how many files it has.
    pub fn blank(summary: &Summary) -> Facts {
        Facts {
            files: summary.files,
            ..Facts::default()
        }
    }

    /// Whether two choices are the same but for padding, which never matters.
    pub fn is_same(&self, one: &Choice, other: &Choice) -> bool {
        let is_padding = |at: &usize| self.padding.binary_search(at).is_ok();
        let pairs = one.digits.bytes().zip(other.digits.bytes()).enumerate();
        one.digits.len() == other.digits.len()
            && pairs
                .into_iter()
                .all(|(at, (a, b))| a == b || is_padding(&at))
    }

    /// All files, whatever is in them.
    pub fn everything(&self) -> Choice {
        self.choice(None, &BTreeMap::new()).unwrap_or_default()
    }

    /// How the choice is said when that is shorter.
    pub fn in_short(&self, choice: &Choice) -> Cow<'static, str> {
        if *choice == self.everything() {
            "all".into()
        } else {
            choice.digits.clone().into()
        }
    }
}

/// Which files are wanted: a digit from 0 to 7 for each, 0 for one that is not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Choice {
    digits: String,
}

impl Choice {
    pub fn digits(&self) -> &str {
        &self.digits
    }

    pub fn priority(&self, file: usize) -> i64 {
        let digit = self.digits.as_bytes().get(file);
        digit.map_or(0, |digit| i64::from(digit.wrapping_sub(b'0')))
    }

    /// The files that are wanted, by number.
    pub fn wanted(&self) -> impl Iterator<Item = u64> {
        let digits = (0..).zip(self.digits.bytes());
        digits
            .filter(|(_, digit)| *digit != NOT_WANTED)
            .map(|(file, _)| file)
    }
}

/// The torrent to be downloaded, without a choice of files.
pub(crate) fn new_torrent(id: u64, add: &Add, folder: &Folder) -> NewTorrent {
    NewTorrent {
        id,
        resume: if add.check {
            Resume::Check
        } else {
            Resume::Saved
        },
        top: (!folder.top.is_empty()).then(|| folder.top.clone()),
        files: "all".into(),
        trackers: add.trackers.clone(),
        guard: add.guard,
        sequential: add.sequential,
        down: rate(add.max_down),
        up: rate(add.max_up),
        peers: add.max_peers.clamp(0, MOST_CONNECTIONS),
        goal: goal(add.seed_ratio, add.seed_time),
        path: folder.path.clone(),
    }
}

/// Bytes per second, 0 for no limit.
pub(crate) fn rate(n: i64) -> i64 {
    n.clamp(0, FASTEST)
}

/// A negative time means that it is not to seed at all.
pub(crate) fn goal(ratio: f64, minutes: i64) -> Goal {
    if minutes < 0 {
        return Goal::None;
    }
    // What is no number, or below zero, is 0
    let millionths = (ratio.max(0.0) * 1e6).round() as i64;
    Goal::Reached {
        ratio: millionths.min(LARGEST_NUMBER.cast_signed()),
        minutes: minutes.min(i64::from(i32::MAX)),
    }
}
