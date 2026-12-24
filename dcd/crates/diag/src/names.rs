//! The names that are known: what is downloaded, from where and by whom.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use crate::redact::is_mark;

/// Words of our own messages. They never stand for a name, whatever a task or
/// an account happens to be called.
const OWN: &str = "
    admin administrator administrators guest everyone public homes home share shares data logs log
    download downloads downloading downloaded center torrent torrents magnet engine engines task tasks
    file files folder folders temp tmp seed seeding seeds peer peers tracker trackers error errors
    failed started stopped stopping ready running restart restarted version update updates http https
    ftp ftps sftp scp none null true false default unknown libtorrent dc-bt dc-dl dcd qpkg multimedia
    web recordings container station";

/// What a name stands for. The number is that of a task or an account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum What {
    /// One of its ids.
    Task(u32),
    Link(u32),
    /// A name, a file or a folder of it.
    Name(u32),
    Host,
    Account(u32),
}

/// All of them, to be found in a line at once, so that thousands of file names
/// cost one pass over it.
#[derive(Default)]
pub(crate) struct Names {
    /// By which code the export calls a task.
    codes: Vec<String>,
    accounts: u32,
    known: HashMap<Box<str>, What>,
    /// How long the names are that begin with these bytes, the longest first.
    lengths: HashMap<[u8; 4], Vec<usize>>,
}

impl Names {
    /// Begins with another task.
    pub fn task(&mut self, code: String) -> u32 {
        self.codes.push(code);
        u32::try_from(self.codes.len() - 1).unwrap_or(u32::MAX)
    }

    /// The first thing a text stands for is what it is taken for.
    pub fn add(&mut self, text: &str, what: What) {
        let text = text.trim();
        if !is_usable(text, what) {
            return;
        }
        let text = text.to_ascii_lowercase();
        let (start, length) = (start(text.as_bytes()), text.len());
        let Entry::Vacant(new) = self.known.entry(text.into()) else {
            return;
        };
        new.insert(what);
        let lengths = self.lengths.entry(start).or_default();
        if let Err(place) = lengths.binary_search_by(|other| length.cmp(other)) {
            lengths.insert(place, length);
        }
    }

    pub fn account(&mut self, text: &str) {
        let before = self.known.len();
        self.add(text, What::Account(self.accounts + 1));
        self.accounts += u32::from(self.known.len() > before);
    }

    /// The longest name that begins at this place. The line is in lower case.
    pub fn at(&self, line: &str, place: usize) -> Option<(usize, What)> {
        let rest = line.as_bytes().get(place..)?;
        if !is_edge(line, place) {
            return None;
        }
        // Four bytes, or less of a name that has no more
        (1..=rest.len().min(4)).rev().find_map(|bytes| {
            let lengths = self.lengths.get(&start(&rest[..bytes]))?;
            lengths.iter().find_map(|length| {
                let what = self.known.get(line.get(place..place + length)?)?;
                is_edge(line, place + length).then_some((*length, *what))
            })
        })
    }

    /// How the export writes it.
    pub fn mark(&self, what: What) -> String {
        let code = |task: u32| self.codes.get(task as usize).map_or("", String::as_str);
        match what {
            What::Task(task) => format!("<task {}>", code(task)),
            What::Link(task) => format!("<link of task {}>", code(task)),
            What::Name(task) => format!("<name in task {}>", code(task)),
            What::Host => "<host>".to_owned(),
            What::Account(number) => format!("<account {number}>"),
        }
    }
}

fn start(text: &[u8]) -> [u8; 4] {
    let mut start = [0; 4];
    for (to, from) in start.iter_mut().zip(text) {
        *to = *from;
    }
    start
}

/// Whether hiding a text hides anything. Short words, numbers and our own words
/// would only make the log useless.
fn is_usable(text: &str, what: What) -> bool {
    let is_number = !text.contains(|c: char| !c.is_ascii_digit() && !" .,:;-_+()[]/".contains(c));
    let long_enough = match what {
        What::Task(_) | What::Link(_) => !text.is_empty(),
        // Somebody may be called by a number
        What::Account(_) if is_number => return text.len() >= 4,
        What::Account(_) => !text.is_empty(),
        What::Name(_) | What::Host => text.len() >= 4,
    };
    long_enough
        && !is_number
        && !OWN
            .split_whitespace()
            .any(|own| own.eq_ignore_ascii_case(text))
}

/// Whether no word goes on over this place: "photos" is not a part of
/// "photoshop".
fn is_edge(line: &str, place: usize) -> bool {
    let is_word = |c: char| c.is_ascii_alphanumeric() || is_foreign(c);
    let (before, behind) = line.split_at(place);
    !(before.ends_with(is_word) && behind.starts_with(is_word))
}

/// Whether a character belongs to a word that is not English. Our messages have
/// none of those.
pub(crate) fn is_foreign(c: char) -> bool {
    !c.is_ascii() && !c.is_whitespace() && !is_mark(c) && !"…—–·“”‘’".contains(c)
}
