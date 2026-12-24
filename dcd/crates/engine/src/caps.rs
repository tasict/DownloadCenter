use serde::Serialize;

/// What an engine can do. The API answers with these names, in this order: they
/// are read by others, so none goes and none comes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Caps {
    pub socks5_peers: bool,
    pub socks5_trackers: bool,
    pub http_proxy: bool,
    pub upnp: bool,
    pub file_priority_levels: bool,
    pub global_conn_limit: bool,
    pub sequential: bool,
    /// Complete data goes to its destination, and the torrent goes on seeding.
    /// Since 2.0 the daemon sees to that.
    pub move_while_seeding: bool,
    pub webseeds: bool,
    pub resume_import_official: bool,
    pub urls: bool,
    pub torrents: bool,
    /// FTP and FTPS.
    pub ftp: bool,
    pub sftp: bool,
    pub scp: bool,
    pub socks5_urls: bool,
    /// It can be told to look for peers again, and says what it knows of each
    /// tracker.
    pub peer_refresh: bool,
    /// Data that is at the destination already is taken over, by the daemon as
    /// well.
    pub adopt_data: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names of the 1.x daemon. Programs of others read them in `GET /me`.
    #[test]
    fn what_is_answered_stays_as_it_is() {
        let all = serde_json::to_string(&Caps::default());
        let names = [
            "socks5_peers",
            "socks5_trackers",
            "http_proxy",
            "upnp",
            "file_priority_levels",
            "global_conn_limit",
            "sequential",
            "move_while_seeding",
            "webseeds",
            "resume_import_official",
            "urls",
            "torrents",
            "ftp",
            "sftp",
            "scp",
            "socks5_urls",
            "peer_refresh",
            "adopt_data",
        ];
        let expected = names.map(|name| format!("\"{name}\":false")).join(",");
        assert_eq!(all.unwrap(), format!("{{{expected}}}"));
    }
}
