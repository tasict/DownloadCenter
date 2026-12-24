use std::{io, slice};

use libc::{PT_GNU_RELRO, PT_LOAD, c_int, c_void, dl_phdr_info, size_t};
use rustix::mm::{MprotectFlags, mprotect};

#[cfg(target_pointer_width = "64")]
type ProgramHeader = libc::Elf64_Phdr;
#[cfg(target_pointer_width = "32")]
type ProgramHeader = libc::Elf32_Phdr;

/// A range of addresses, the end not included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub start: usize,
    pub end: usize,
}

/// Makes the part of the executable that is only written while it is loaded
/// (the relocated tables of function pointers) read-only, and returns it.
/// `None` when the executable has no such part, or none that fills a page.
///
/// A dynamic loader does this. A static executable has none, and the start-up
/// code of musl leaves the region writable. To be called first thing in
/// `main`; calling it again changes nothing.
pub fn protect_relro() -> io::Result<Option<Region>> {
    let Some(region) = find()? else {
        return Ok(None);
    };
    // SAFETY: `region` is whole pages of the executable's own relocated data
    // (see `whole_pages`). The linker put nothing there that is written after
    // the relocation, which was over before `main`, and reading stays allowed.
    unsafe {
        mprotect(
            region.start as *mut c_void,
            region.end - region.start,
            MprotectFlags::READ,
        )?;
    }
    Ok(Some(region))
}

/// The region of the running executable.
fn find() -> io::Result<Option<Region>> {
    extern "C" fn first(info: *mut dl_phdr_info, _: size_t, out: *mut c_void) -> c_int {
        // SAFETY: called by dl_iterate_phdr with a valid description and with
        // the pointer `find` passes, which nothing else uses meanwhile.
        let (info, out) = unsafe { (&*info, &mut *out.cast::<Option<Segments>>()) };
        // SAFETY: the description names the program headers of the executable,
        // which stay mapped and unchanged.
        let headers = unsafe { slice::from_raw_parts(info.dlpi_phdr, info.dlpi_phnum.into()) };
        *out = Some(Segments::new(info.dlpi_addr as usize, headers));
        // The executable comes first; a static one is alone
        1
    }
    let mut found: Option<Segments> = None;
    // SAFETY: the callback has the type dl_iterate_phdr expects, and the
    // pointer to `found` is valid during the call.
    unsafe { libc::dl_iterate_phdr(Some(first), (&raw mut found).cast()) };
    let page = rustix::param::page_size();
    match found {
        Some(Segments {
            relro: Some(relro),
            loads,
        }) => whole_pages(relro, &loads, page),
        _ => Ok(None),
    }
}

/// Where the segments of the executable are in memory.
struct Segments {
    relro: Option<Region>,
    loads: Vec<Region>,
}

impl Segments {
    fn new(base: usize, headers: &[ProgramHeader]) -> Segments {
        let place = |h: &ProgramHeader| {
            let start = base.wrapping_add(h.p_vaddr as usize);
            Region {
                start,
                end: start.saturating_add(h.p_memsz as usize),
            }
        };
        Segments {
            relro: headers.iter().find(|h| h.p_type == PT_GNU_RELRO).map(place),
            loads: headers
                .iter()
                .filter(|h| h.p_type == PT_LOAD)
                .map(place)
                .collect(),
        }
    }
}

/// The pages of the relocated data, both ends rounded down to a page of this
/// machine, as musl's loader does it: on a kernel with large pages the last
/// one can also hold ordinary data, which has to stay writable. The first page
/// belongs to the same loaded segment; if it does not, this is not a layout
/// the linker makes, and changing the access of code would end the process.
fn whole_pages(relro: Region, loads: &[Region], page: usize) -> io::Result<Option<Region>> {
    let down = |a: usize| a - a % page;
    let region = Region {
        start: down(relro.start),
        end: down(relro.end),
    };
    if region.start >= region.end {
        return Ok(None);
    }
    let shared = loads.iter().any(|l| {
        let inside = l.start <= relro.start && relro.start < l.end;
        !inside && l.start < region.end && region.start < l.end
    });
    if shared
        || !loads
            .iter()
            .any(|l| l.start <= relro.start && relro.end <= l.end.next_multiple_of(page))
    {
        return Err(io::Error::other("unexpected layout of the executable"));
    }
    Ok(Some(region))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(start: usize, end: usize) -> Region {
        Region { start, end }
    }

    #[test]
    fn rounding() {
        let loads = [
            r(0x0, 0x5000),
            r(0x10000, 0x58000),
            r(0x60120, 0x79000),
            r(0x80000, 0x90000),
        ];
        let relro = r(0x60120, 0x79000);
        assert_eq!(
            whole_pages(relro, &loads, 0x1000).unwrap(),
            Some(r(0x60000, 0x79000))
        );
        // 32 KiB pages: the last one is left out
        assert_eq!(
            whole_pages(relro, &loads, 0x8000).unwrap(),
            Some(r(0x60000, 0x78000))
        );
        assert_eq!(
            whole_pages(relro, &loads, 0x10000).unwrap(),
            Some(r(0x60000, 0x70000))
        );
        // Less than a page
        assert_eq!(
            whole_pages(r(0x60120, 0x60800), &loads, 0x1000).unwrap(),
            None
        );
        // The first page is also code: refused
        assert!(whole_pages(relro, &loads, 0x20000).unwrap().is_none());
        let close = [r(0x0, 0x60100), r(0x60120, 0x79000)];
        assert!(whole_pages(relro, &close, 0x1000).is_err());
        // Not in any segment
        assert!(whole_pages(relro, &loads[..2], 0x1000).is_err());
    }

    /// The access of every mapping that overlaps the region.
    fn access(region: Region) -> Vec<String> {
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
        maps.lines()
            .filter_map(|l| {
                let (range, rest) = l.split_once(' ')?;
                let (a, b) = range.split_once('-')?;
                let (a, b) = (
                    usize::from_str_radix(a, 16).ok()?,
                    usize::from_str_radix(b, 16).ok()?,
                );
                (a < region.end && region.start < b).then(|| rest[..4].to_owned())
            })
            .collect()
    }

    static TABLE: [fn() -> usize; 2] = [rustix::param::page_size, access_test];

    fn access_test() -> usize {
        7
    }

    #[test]
    fn the_region_becomes_read_only() {
        let region = find().unwrap().expect("a static PIE with RELRO");
        let before = access(region);
        assert!(!before.is_empty());
        assert_eq!(protect_relro().unwrap(), Some(region));
        let after = access(region);
        println!("relro {region:x?}: {before:?} -> {after:?}");
        assert!(
            !after.is_empty() && after.iter().all(|a| a == "r--p"),
            "{after:?}"
        );
        // What was relocated is in there, and still works
        let at = (&raw const TABLE) as usize;
        assert!(
            region.start <= at && at < region.end,
            "{at:x} not in {region:x?}"
        );
        assert_eq!(std::hint::black_box(&TABLE)[1](), 7);
        // Once more: the same
        assert_eq!(protect_relro().unwrap(), Some(region));
    }
}
