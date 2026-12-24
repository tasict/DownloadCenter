use std::fs;

/// What a process takes, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    /// Resident pages, shared ones counted in full.
    pub resident: u64,
    /// The process's share of its resident pages. `None` where the kernel does
    /// not say (`smaps_rollup` came with 4.14).
    pub proportional: Option<u64>,
}

/// The memory of this machine in bytes, as the kernel reports it.
pub fn total_memory() -> Option<u64> {
    field(&fs::read_to_string("/proc/meminfo").ok()?, "MemTotal:")
}

/// The memory of a process, `None` for this one.
pub fn memory_of(pid: Option<u32>) -> Option<Memory> {
    let dir = pid.map_or_else(|| "/proc/self".to_owned(), |p| format!("/proc/{p}"));
    let status = fs::read_to_string(format!("{dir}/status")).ok()?;
    let rollup = fs::read_to_string(format!("{dir}/smaps_rollup")).ok();
    Some(Memory {
        // A process that has ended but was not waited for has no such line
        resident: field(&status, "VmRSS:")?,
        proportional: rollup.and_then(|r| field(&r, "Pss:")),
    })
}

/// The value of a line like `MemTotal:  8056104 kB`.
fn field(text: &str, name: &str) -> Option<u64> {
    let line = text.lines().find_map(|l| l.strip_prefix(name))?;
    let kib: u64 = line.trim().strip_suffix("kB")?.trim_end().parse().ok()?;
    kib.checked_mul(1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields() {
        let text = "MemTotal:        515460 kB\nMemFree:  1 kB\nHugePages_Total:       0\n";
        assert_eq!(field(text, "MemTotal:"), Some(515460 * 1024));
        assert_eq!(field(text, "HugePages_Total:"), None);
        assert_eq!(field(text, "Mem"), None);
        assert_eq!(field(text, "Swap:"), None);
        assert_eq!(
            field("MemTotal: 99999999999999999999 kB", "MemTotal:"),
            None
        );
        assert_eq!(
            field("MemTotal: 18446744073709551615 kB", "MemTotal:"),
            None
        );
    }

    #[test]
    fn this_process() {
        assert!(total_memory().unwrap() > 1 << 20);
        let m = memory_of(None).unwrap();
        assert!(m.resident > 0);
        assert!(m.proportional.is_none_or(|p| p > 0));
        assert!(memory_of(Some(std::process::id())).is_some());
        assert_eq!(memory_of(Some(u32::MAX)), None);
    }
}
