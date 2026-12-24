//! A ZIP file, written from the beginning to the end.

use std::io::{self, Write};

use dcd_sys::LocalTime;
use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};

/// The version of the format that has all of what is used here.
const VERSION: u16 = 20;
/// The size and the checksum of a file come behind it.
const FLAGS: u16 = 1 << 3;
const DEFLATE: u16 = 8;

/// The files go out as they are written. Each has less than 4 GiB.
pub(crate) struct Zip<W> {
    to: Counted<W>,
    time: [u16; 2],
    /// The list of them, which is the end of the file.
    files: Vec<u8>,
    number: u16,
}

impl<W: Write> Zip<W> {
    pub fn new(to: W, now: LocalTime) -> Zip<W> {
        let two = |high: u32, middle: u32, low: u32| (high << 11 | middle << 5 | low) as u16;
        let year = u32::try_from(now.year - 1980).unwrap_or(0).min(127);
        Zip {
            to: Counted { to, written: 0 },
            time: [
                two(now.hour, now.minute, now.second / 2),
                (year << 9 | now.month << 5 | now.day) as u16,
            ],
            files: Vec::new(),
            number: 0,
        }
    }

    /// Adds a file with what `write` writes.
    pub fn file(
        &mut self,
        name: &str,
        write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<()> {
        let place = self.to.written;
        let length = u16::try_from(name.len()).map_err(io::Error::other)?;
        let head = |head: &mut Record, sizes: [u32; 3]| {
            head.short(VERSION).short(FLAGS).short(DEFLATE);
            head.short(self.time[0]).short(self.time[1]);
            head.long(sizes[0]).long(sizes[1]).long(sizes[2]);
            // Nothing extra
            head.short(length).short(0);
        };
        let mut local = Record::new(0x0403_4b50);
        head(&mut local, [0; 3]);
        self.to.write_all(&local.0)?;
        self.to.write_all(name.as_bytes())?;
        let start = self.to.written;
        let sum = {
            let mut content = Content {
                to: DeflateEncoder::new(&mut self.to, Compression::default()),
                sum: Crc::new(),
            };
            write(&mut content)?;
            content.to.try_finish()?;
            content.sum
        };
        let sizes = [sum.sum(), self.to.written.wrapping_sub(start), sum.amount()];
        let mut end = Record::new(0x0807_4b50);
        end.long(sizes[0]).long(sizes[1]).long(sizes[2]);
        self.to.write_all(&end.0)?;

        let mut entry = Record::new(0x0201_4b50);
        entry.short(VERSION);
        head(&mut entry, sizes);
        // No comment, disk 0, no attributes
        entry.short(0).short(0).short(0).long(0).long(place);
        self.files.extend(entry.0);
        self.files.extend(name.as_bytes());
        self.number += 1;
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<()> {
        let place = self.to.written;
        self.to.write_all(&self.files)?;
        let mut end = Record::new(0x0605_4b50);
        end.short(0).short(0).short(self.number).short(self.number);
        end.long(self.to.written - place).long(place).short(0);
        self.to.write_all(&end.0)?;
        self.to.flush()
    }
}

/// Numbers are written with their lowest byte first.
struct Record(Vec<u8>);

impl Record {
    fn new(signature: u32) -> Record {
        Record(signature.to_le_bytes().into())
    }

    fn short(&mut self, n: u16) -> &mut Record {
        self.0.extend(n.to_le_bytes());
        self
    }

    fn long(&mut self, n: u32) -> &mut Record {
        self.0.extend(n.to_le_bytes());
        self
    }
}

struct Counted<W> {
    to: W,
    written: u32,
}

impl<W: Write> Write for Counted<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let written = self.to.write(data)?;
        self.written = u32::try_from(written)
            .ok()
            .and_then(|written| self.written.checked_add(written))
            .ok_or_else(|| io::Error::other("too much for a ZIP file"))?;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.to.flush()
    }
}

struct Content<W: Write> {
    to: DeflateEncoder<W>,
    sum: Crc,
}

impl<W: Write> Write for Content<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let written = self.to.write(data)?;
        self.sum.update(&data[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.to.flush()
    }
}
