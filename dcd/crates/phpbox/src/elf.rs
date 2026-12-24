//! What a program needs to be started: as much of the ELF format as it takes to
//! find the libraries of PHP without running anything.

use std::fs::File;
use std::os::unix::fs::FileExt;

/// More than any real file has.
const MAX_SEGMENTS: usize = 128;
const MAX_ENTRIES: usize = 4096;
const MAX_NAMES: usize = 256;
const MAX_TEXT: usize = 4096;

/// What kind of machine a file is for. The loader skips the libraries of
/// another kind, which some NAS have beside their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Machine {
    wide: bool,
    number: u16,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Elf {
    pub machine: Machine,
    /// The program that loads this one; a program without libraries has none.
    pub loader: Option<String>,
    /// The libraries, by the names they are looked for.
    pub libraries: Vec<String>,
    /// Where it wants them looked for first.
    pub folders: Vec<String>,
}

struct Segment {
    kind: u32,
    offset: u64,
    address: u64,
    size: u64,
}

impl Elf {
    /// `None` for anything that is not a little-endian ELF file, or is damaged.
    pub fn read(file: &File) -> Option<Elf> {
        let head = exactly(file, 0, 52)?;
        let wide = match head.get(..6)? {
            [0x7f, b'E', b'L', b'F', 1, 1] => false,
            [0x7f, b'E', b'L', b'F', 2, 1] => true,
            _ => return None,
        };
        let number = u16::try_from(number(&head, 18, 2)?).ok()?;
        let segments = segments(file, wide)?;
        let find = |kind| segments.iter().find(|segment| segment.kind == kind);

        const DYNAMIC: u32 = 2;
        const INTERPRETER: u32 = 3;
        let loader = match find(INTERPRETER) {
            Some(segment) => Some(text(file, segment.offset)?),
            None => None,
        };
        let mut elf = Elf {
            machine: Machine { wide, number },
            loader,
            libraries: Vec::new(),
            folders: Vec::new(),
        };
        if let Some(dynamic) = find(DYNAMIC) {
            elf.read_dynamic(file, dynamic, &segments)?;
        }
        Some(elf)
    }

    fn read_dynamic(&mut self, file: &File, at: &Segment, segments: &[Segment]) -> Option<()> {
        const NEEDED: u64 = 1;
        const TEXTS: u64 = 5;
        const RPATH: u64 = 15;
        const RUNPATH: u64 = 29;
        let word = if self.machine.wide { 8 } else { 4 };
        let size = usize::try_from(at.size).ok()?;
        let entries = exactly(file, at.offset, size.min(MAX_ENTRIES * 2 * word))?;
        let entries: Vec<(u64, u64)> = entries
            .chunks_exact(2 * word)
            .map_while(|entry| Some((number(entry, 0, word)?, number(entry, word, word)?)))
            .take_while(|(tag, _)| *tag != 0)
            .collect();
        let values = |wanted| {
            let entries = entries.iter().filter(move |(tag, _)| *tag == wanted);
            entries.map(|(_, value)| *value).take(MAX_NAMES)
        };
        // An address in the memory of the program
        let Some(texts) = values(TEXTS).next() else {
            return Some(());
        };
        let texts = segments.iter().find_map(|segment| {
            const LOAD: u32 = 1;
            let inside = texts.checked_sub(segment.address)?;
            let holds = segment.kind == LOAD && inside < segment.size;
            holds.then(|| segment.offset.checked_add(inside)).flatten()
        })?;
        let text = |at: u64| text(file, texts.checked_add(at)?);
        self.libraries = values(NEEDED).map(text).collect::<Option<_>>()?;
        for list in values(RUNPATH).chain(values(RPATH)) {
            self.folders
                .extend(text(list)?.split(':').map(str::to_owned));
        }
        Some(())
    }
}

fn segments(file: &File, wide: bool) -> Option<Vec<Segment>> {
    let head = exactly(file, 0, if wide { 64 } else { 52 })?;
    let (table, size, count) = if wide {
        (number(&head, 32, 8)?, 56, number(&head, 56, 2)?)
    } else {
        (number(&head, 28, 4)?, 32, number(&head, 44, 2)?)
    };
    let count = usize::try_from(count).ok()?.min(MAX_SEGMENTS);
    let table = exactly(file, table, count * size)?;
    let segment = |entry: &[u8]| {
        let field = |narrow, at| {
            let (at, len) = if wide { (at, 8) } else { (narrow, 4) };
            number(entry, at, len)
        };
        Some(Segment {
            kind: u32::try_from(number(entry, 0, 4)?).ok()?,
            offset: field(4, 8)?,
            address: field(8, 16)?,
            size: field(16, 32)?,
        })
    };
    table.chunks_exact(size).map(segment).collect()
}

fn exactly(file: &File, at: u64, len: usize) -> Option<Vec<u8>> {
    let mut bytes = vec![0; len];
    file.read_exact_at(&mut bytes, at).ok()?;
    Some(bytes)
}

fn number(bytes: &[u8], at: usize, len: usize) -> Option<u64> {
    let bytes = bytes.get(at..at.checked_add(len)?)?;
    let shifted = |number, byte: &u8| number << 8 | u64::from(*byte);
    Some(bytes.iter().rev().fold(0, shifted))
}

/// The text that starts there and ends with a zero.
fn text(file: &File, at: u64) -> Option<String> {
    let mut bytes = vec![0; MAX_TEXT];
    let got = file.read_at(&mut bytes, at).ok()?;
    let bytes = bytes.get(..got)?;
    let end = bytes.iter().position(|byte| *byte == 0)?;
    String::from_utf8(bytes.get(..end)?.to_vec()).ok()
}
