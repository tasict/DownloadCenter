//! What to fetch: the pieces that are there, the connections and their ranges.
//! Nothing here reads or writes; whoever moves the bytes asks for ranges and
//! says how far each one is.

use dcd_compat::encoding::hex;

/// How finely progress is recorded.
const PIECE: u64 = 1 << 20;
/// Larger files get larger pieces.
const MAX_PIECES: u64 = 16384;
/// A connection takes over at least this much of another one's range.
const MIN_SPLIT: u64 = 4 << 20;
/// The largest file a server's word is taken for, and the largest one ext4 can
/// hold.
pub(crate) const MAX_SIZE: u64 = 1 << 44;

/// Limits for progress that was saved.
const PIECE_LENGTHS: std::ops::RangeInclusive<u64> = 1 << 10..=1 << 30;
const MAX_SAVED: u64 = 1 << 24;

/// Which pieces of a file are there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pieces {
    size: u64,
    length: u64,
    count: usize,
    /// The first piece in the highest bit.
    bits: Vec<u8>,
    /// The bytes of the pieces that are there.
    present: u64,
    /// All pieces before this one are there.
    first_gap: usize,
    /// `bits` in hexadecimal, as long as they are the same.
    text: Option<String>,
}

impl Pieces {
    /// For a file with something in it.
    pub fn new(size: u64) -> Pieces {
        let mut length = PIECE;
        while size / length > MAX_PIECES {
            length *= 2;
        }
        let count = size.div_ceil(length) as usize;
        Pieces {
            size,
            length,
            count,
            bits: vec![0; count.div_ceil(8)],
            present: 0,
            first_gap: 0,
            text: None,
        }
    }

    /// From saved numbers, `None` when they do not add up.
    pub fn saved(size: u64, length: u64, bits: &[u8]) -> Option<Pieces> {
        if !(1..=MAX_SIZE).contains(&size) || !PIECE_LENGTHS.contains(&length) {
            return None;
        }
        let count = size.div_ceil(length);
        if count > MAX_SAVED || bits.len() as u64 != count.div_ceil(8) {
            return None;
        }
        let mut pieces = Pieces {
            size,
            length,
            count: count as usize,
            bits: vec![0; bits.len()],
            present: 0,
            first_gap: 0,
            text: None,
        };
        for i in 0..pieces.count {
            if bits[i / 8] & (0x80 >> (i % 8)) != 0 {
                pieces.set(i);
            }
        }
        Some(pieces)
    }

    pub fn has(&self, i: usize) -> bool {
        self.bits[i / 8] & (0x80 >> (i % 8)) != 0
    }

    fn start(&self, i: usize) -> u64 {
        i as u64 * self.length
    }

    fn end(&self, i: usize) -> u64 {
        self.start(i + 1).min(self.size)
    }

    pub fn set(&mut self, i: usize) {
        if self.has(i) {
            return;
        }
        self.bits[i / 8] |= 0x80 >> (i % 8);
        self.present += self.end(i) - self.start(i);
        self.text = None;
        while self.first_gap < self.count && self.has(self.first_gap) {
            self.first_gap += 1;
        }
    }

    /// Counts the whole pieces before this position as there.
    pub fn set_before(&mut self, position: u64) {
        for i in 0..(position / self.length) as usize {
            self.set(i);
        }
    }

    fn clear(&mut self) {
        self.bits.fill(0);
        self.present = 0;
        self.first_gap = 0;
        self.text = None;
    }

    pub fn complete(&self) -> bool {
        self.first_gap == self.count
    }

    /// Where the last piece that is there ends: the file has to be this long.
    pub fn reach(&self) -> u64 {
        (0..self.count)
            .rev()
            .find(|i| self.has(*i))
            .map_or(0, |i| self.end(i))
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn length(&self) -> u64 {
        self.length
    }

    pub fn count(&self) -> usize {
        self.count
    }

    pub fn text(&mut self) -> &str {
        self.text.get_or_insert_with(|| hex(&self.bits))
    }
}

/// A range that is being fetched.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Range {
    id: u32,
    position: u64,
    /// `None` until the stream ends.
    end: Option<u64>,
    /// The next piece to be completed.
    next: usize,
    /// dc-dl writes it up to `end`, and has to be asked to stop before.
    is_written: bool,
    /// That was asked, and not answered yet.
    is_asked: bool,
}

/// A range for a new connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Order {
    pub id: u32,
    pub from: u64,
    pub to: Option<u64>,
}

/// What one more connection has to begin with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    Fetch(Order),
    /// Have this range end earlier: what is behind that is for the new
    /// connection, once it is certain that nobody else writes there. The answer
    /// goes to [`Plan::shortened`].
    Shorten {
        id: u32,
        to: u64,
    },
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Plan {
    /// `None` when the server did not say.
    size: Option<u64>,
    /// `None` without a size, and for an empty file.
    pieces: Option<Pieces>,
    /// Parts can be fetched, so there can be several connections, and a broken
    /// one goes on where it was.
    ranges: bool,
    running: Vec<Range>,
    ended: bool,
    /// The furthest any connection got.
    furthest: u64,
    last_id: u32,
}

impl Plan {
    pub fn new(size: Option<u64>, ranges: bool) -> Plan {
        Plan {
            size,
            pieces: size.filter(|n| *n > 0).map(Pieces::new),
            ranges: ranges && size.is_some_and(|n| n > 0),
            ..Plan::default()
        }
    }

    pub fn resumed(pieces: Pieces) -> Plan {
        Plan {
            size: Some(pieces.size),
            pieces: Some(pieces),
            ranges: true,
            ..Plan::default()
        }
    }

    pub fn size(&self) -> Option<u64> {
        self.size
    }

    pub fn ranges(&self) -> bool {
        self.ranges
    }

    pub fn pieces_mut(&mut self) -> Option<&mut Pieces> {
        self.pieces.as_mut()
    }

    pub fn connections(&self) -> usize {
        self.running.len()
    }

    pub fn furthest(&self) -> u64 {
        self.furthest
    }

    /// Everything is there.
    pub fn finished(&self) -> bool {
        match (&self.size, &self.pieces) {
            (None, _) => self.ended,
            (Some(_), None) => true,
            (Some(_), Some(pieces)) => pieces.complete(),
        }
    }

    fn begin(&mut self, from: u64, to: Option<u64>, next: usize) -> Order {
        self.last_id += 1;
        let id = self.last_id;
        self.running.push(Range {
            id,
            position: from,
            end: to,
            next,
            is_written: false,
            is_asked: false,
        });
        Order { id, from, to }
    }

    /// The whole file, for the connection whose answer said what it is.
    pub fn first(&mut self) -> Order {
        self.begin(0, self.size, 0)
    }

    /// The next range for one more connection: a part nobody is fetching, else
    /// the second half of what the slowest one has left. No two connections ever
    /// have a byte in common.
    pub fn assign(&mut self) -> Option<Next> {
        let Some(size) = self.size else {
            let is_free = self.running.is_empty() && !self.ended;
            return is_free.then(|| Next::Fetch(self.begin(0, None, 0)));
        };
        if !self.ranges {
            if !self.running.is_empty() || self.finished() {
                return None;
            }
            // A broken stream that cannot be continued starts again
            if let Some(pieces) = &mut self.pieces {
                pieces.clear();
            }
            return Some(Next::Fetch(self.begin(0, Some(size), 0)));
        }
        let pieces = self.pieces.as_ref()?;
        let open = |i: usize| !pieces.has(i) && !self.covered(i, pieces.length);
        let gap = (pieces.first_gap..pieces.count).find(|i| open(*i));
        if let Some(first) = gap {
            let last = (first..pieces.count)
                .take_while(|i| open(*i))
                .last()
                .unwrap_or(first);
            let (from, to) = (pieces.start(first), pieces.end(last));
            return Some(Next::Fetch(self.begin(from, Some(to), first)));
        }
        // What will be free after the answer comes first
        if self.running.iter().any(|r| r.is_asked) {
            return None;
        }
        let length = pieces.length;
        let left = |r: &Range| r.end.unwrap_or(size).saturating_sub(r.position);
        // The first one when several have as much left
        let mut largest: Option<&mut Range> = None;
        for range in &mut self.running {
            if left(range) > largest.as_deref().map_or(0, left) {
                largest = Some(range);
            }
        }
        let range = largest.filter(|r| left(r) >= 2 * MIN_SPLIT)?;
        let end = range.end.unwrap_or(size);
        let middle = (range.position + (end - range.position) / 2).next_multiple_of(length);
        if middle <= range.position || middle >= end {
            return None;
        }
        if range.is_written {
            range.is_asked = true;
            return Some(Next::Shorten {
                id: range.id,
                to: middle,
            });
        }
        range.end = Some(middle);
        let next = (middle / length) as usize;
        Some(Next::Fetch(self.begin(middle, Some(end), next)))
    }

    /// The range is being written from now on: from where to where. `None` when
    /// there is nothing left of it. An end nobody knows is the largest there is.
    pub fn write(&mut self, id: u32) -> Option<(u64, u64)> {
        let range = self.range(id)?;
        range.is_written = true;
        let end = range.end.unwrap_or(MAX_SIZE);
        (range.position < end).then_some((range.position, end))
    }

    /// Where a range ends, now that it was asked to end earlier. When that is
    /// where it ended before, it was too fast.
    pub fn shortened(&mut self, id: u32, to: u64) {
        if let Some(range) = self.range(id) {
            range.is_asked = false;
            range.end = Some(to);
        }
    }

    /// Whether a running connection will fetch this piece.
    fn covered(&self, i: usize, length: u64) -> bool {
        self.running.iter().any(|r| {
            r.end
                .is_none_or(|end| i >= r.next && (i as u64) < end.div_ceil(length))
        })
    }

    fn range(&mut self, id: u32) -> Option<&mut Range> {
        self.running.iter_mut().find(|r| r.id == id)
    }

    /// A connection has written this many bytes more.
    pub fn advance(&mut self, id: u32, bytes: u64) {
        let Some(range) = self.running.iter_mut().find(|r| r.id == id) else {
            return;
        };
        range.position += bytes;
        self.furthest = self.furthest.max(range.position);
        if let Some(pieces) = &mut self.pieces {
            while range.next < pieces.count && range.position >= pieces.end(range.next) {
                pieces.set(range.next);
                range.next += 1;
            }
        }
    }

    /// The stream of a connection ended well. Whether that is an end of what it
    /// was to fetch.
    pub fn end_of_stream(&mut self, id: u32) -> bool {
        let Some(range) = self.range(id) else {
            return false;
        };
        let (position, end) = (range.position, range.end);
        if end.is_none() {
            self.size = Some(position);
            self.ended = true;
        }
        end.is_none_or(|end| position >= end)
    }

    pub fn close(&mut self, id: u32) {
        self.running.retain(|r| r.id != id);
    }

    pub fn close_all(&mut self) {
        self.running.clear();
    }

    /// How many bytes are there.
    pub fn completed(&self) -> u64 {
        let Some(pieces) = &self.pieces else {
            if self.ended {
                return self.size.unwrap_or(0);
            }
            return self.running.iter().map(|r| r.position).sum();
        };
        let partial = |r: &Range| r.position.saturating_sub(r.next as u64 * pieces.length);
        let partial: u64 = self.running.iter().map(partial).sum();
        (pieces.present + partial).min(pieces.size)
    }
}
