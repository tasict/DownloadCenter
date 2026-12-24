use std::time::Duration;

/// How much is done at once and kept in memory. Results are up to 2 MiB of text
/// from each source.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// The sources one search asks at the same time.
    pub parallel: usize,
    /// The searches of one account, and those of all.
    pub per_owner: usize,
    pub searches: usize,
    /// The `.torrent` files one search keeps, and their bytes.
    pub torrents: usize,
    pub torrent_bytes: usize,
    /// All catalogues together, about.
    pub catalogue_bytes: usize,
    /// How long a catalogue is kept that nobody looks through.
    pub catalogue_unused: Duration,
}

impl Limits {
    pub(crate) const NORMAL: Limits = Limits {
        parallel: 6,
        per_owner: 3,
        searches: 200,
        torrents: 8,
        torrent_bytes: 8 << 20,
        catalogue_bytes: 32 << 20,
        catalogue_unused: Duration::from_secs(2 * 60 * 60),
    };

    /// For a NAS with little memory.
    pub(crate) const LOW: Limits = Limits {
        parallel: 1,
        per_owner: 2,
        searches: 20,
        torrents: 4,
        torrent_bytes: 2 << 20,
        catalogue_bytes: 6 << 20,
        catalogue_unused: Duration::from_secs(30 * 60),
    };
}
