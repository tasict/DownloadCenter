use dcd_compat::url::Url;

use crate::address::is_public_host;
use crate::client::Net;
use crate::policy::Reach;

/// The longest address of a tracker, in bytes.
const MAX_LEN: usize = 512;

/// Why the address of a tracker is not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackerProblem {
    Invalid,
    /// It names this NAS.
    NotAllowed,
}

/// Whether this has the form of a tracker's address: http, https or udp, a
/// host, a port for udp, and nothing that cannot be in a URL.
pub fn tracker_is_valid(text: &str) -> bool {
    if text.is_empty() || text.len() > MAX_LEN || text.bytes().any(|c| c <= b' ' || c == 0x7f) {
        return false;
    }
    let Ok(url) = Url::parse(text) else {
        return false;
    };
    let port = match url.port() {
        "" => url.scheme != "udp",
        port => port.parse::<u16>().is_ok_and(|port| port > 0),
    };
    port && matches!(url.scheme.as_str(), "http" | "https" | "udp")
        && url.opaque.is_empty()
        && !url.hostname().is_empty()
}

impl Net {
    /// Refuses a tracker on this NAS, whatever the form of its address. Names
    /// are not resolved: dc-bt checks the addresses when it connects.
    pub fn check_tracker(&self, text: &str) -> Result<(), TrackerProblem> {
        let url = Url::parse(text).map_err(|_| TrackerProblem::Invalid)?;
        let host = url.hostname();
        // Without a host there is nothing to reach; the form is checked elsewhere
        if host.is_empty() || self.rules().literal(Reach::Guard, &host, "").is_ok() {
            return Ok(());
        }
        Err(TrackerProblem::NotAllowed)
    }

    /// Whether the address of a tracker can be handed on to anyone.
    pub fn is_public_tracker(&self, text: &str) -> bool {
        tracker_is_valid(text)
            && Url::parse(text).is_ok_and(|url| is_public_host(&url.hostname()))
            && self.check_tracker(text).is_ok()
    }
}
