//! What the daemon and its engines may use, by the memory of the NAS.

/// The most memory a NAS of the low profile has, in MiB: models sold with
/// 512 MB or 1 GB, not those with 2 GB.
const LOW: i64 = 1536;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MemoryProfile {
    #[default]
    Normal,
    /// The engines get smaller buffers and lists, and some defaults are lower.
    Low,
}

impl MemoryProfile {
    pub fn name(self) -> &'static str {
        match self {
            MemoryProfile::Normal => "normal",
            MemoryProfile::Low => "low",
        }
    }

    /// From the content of `/proc/meminfo`. `forced` is the content of
    /// `data/memory_profile`, whose first line may name one.
    pub fn detect(meminfo: &str, forced: Option<&str>) -> MemoryProfile {
        let forced = forced
            .and_then(|text| text.split('\n').next())
            .unwrap_or_default();
        match forced.trim().to_lowercase().as_str() {
            "low" => MemoryProfile::Low,
            "normal" => MemoryProfile::Normal,
            _ if (1..=LOW).contains(&total_mib(meminfo)) => MemoryProfile::Low,
            _ => MemoryProfile::Normal,
        }
    }
}

/// The memory of the NAS in MiB, 0 when it is not said.
pub fn total_mib(meminfo: &str) -> i64 {
    let total = meminfo.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        (fields.next() == Some("MemTotal:"))
            .then(|| fields.next())
            .flatten()
    });
    let digits = total.filter(|total| total.bytes().all(|byte| byte.is_ascii_digit()));
    digits
        .and_then(|total| total.parse::<i64>().ok())
        .map_or(0, |kib| kib / 1024)
}
