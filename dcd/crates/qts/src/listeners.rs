use std::fmt;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::str::FromStr;

use crate::Qts;

/// Why a program that listens is not trusted with a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Distrust {
    /// The system does not say who listens.
    Unknown,
    /// Nobody does any more.
    Nobody,
    /// Another user than root does.
    User(u32),
    /// The process that holds the socket is not one of root's, or runs in a
    /// container.
    Process,
}

impl fmt::Display for Distrust {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Distrust::Unknown => f.write_str("the system does not say who listens on it"),
            Distrust::Nobody => f.write_str("nobody listens on it"),
            Distrust::User(uid) => write!(f, "user {uid} listens on it, not root"),
            Distrust::Process => f.write_str("the process that listens on it is not QTS's"),
        }
    }
}

struct Listener {
    address: IpAddr,
    port: u16,
    uid: u32,
    socket: u64,
}

/// What listens on 127.0.0.1 at a port: the sockets of the most exact address,
/// as the system chooses. Any other listener on the port gets no connection
/// from here, so it must not be able to stop the sign-in either.
fn reached(all: Vec<Listener>, port: u16) -> Vec<Listener> {
    let here = IpAddr::from(Ipv4Addr::LOCALHOST);
    let (exact, others): (Vec<_>, Vec<_>) = all
        .into_iter()
        .filter(|listener| listener.port == port)
        .partition(|listener| listener.address == here);
    if exact.is_empty() {
        let any = others.into_iter().filter(|l| l.address.is_unspecified());
        any.collect()
    } else {
        exact
    }
}

/// The listening sockets in `/proc/net/tcp` or `tcp6`.
fn listeners(table: &str) -> impl Iterator<Item = Listener> {
    table.lines().skip(1).filter_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [_, local, _, "0A", _, _, _, uid, _, socket, ..] = fields[..] else {
            return None;
        };
        let (address, port) = local.split_once(':')?;
        Some(Listener {
            address: address_of(address)?,
            port: u16::from_str_radix(port, 16).ok()?,
            uid: uid.parse().ok()?,
            socket: socket.parse().ok()?,
        })
    })
}

/// The system writes the address as numbers of 32 bits, each in the byte
/// order of the machine.
fn address_of(hex: &str) -> Option<IpAddr> {
    let word = |at: usize| {
        let number = u32::from_str_radix(hex.get(at..at + 8)?, 16).ok()?;
        Some(number.to_ne_bytes())
    };
    match hex.len() {
        8 => Some(Ipv4Addr::from(word(0)?).into()),
        32 => {
            let mut bytes = [0; 16];
            for (at, part) in bytes.chunks_mut(4).enumerate() {
                part.copy_from_slice(&word(at * 8)?);
            }
            Some(Ipv6Addr::from(bytes).to_canonical())
        }
        _ => None,
    }
}

/// Whether a process of root that runs in no container has the socket. Its
/// other holders do not matter: a web server hands its socket on to workers
/// that run as somebody else.
fn held_by_root(proc: &Path, socket: u64) -> bool {
    let name = format!("socket:[{socket}]");
    let holds = |process: &Path| {
        let entries = fs::read_dir(process.join("fd")).into_iter().flatten();
        entries
            .flatten()
            .any(|fd| fs::read_link(fd.path()).is_ok_and(|to| to == Path::new(&name)))
    };
    fs::read_dir(proc)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            name.to_str()
                .is_some_and(|name| u32::from_str(name).is_ok())
        })
        .map(|entry| entry.path())
        .any(|process| of_root(&process) && holds(&process))
}

fn of_root(process: &Path) -> bool {
    let status = fs::read_to_string(process.join("status")).unwrap_or_default();
    let values = |name: &str| -> Vec<&str> {
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        line.unwrap_or_default().split_whitespace().collect()
    };
    // The second is the one that counts. A process in a container has a number
    // there too; kernels before 4.1 do not say so
    values("Uid:").get(1) == Some(&"0") && values("NSpid:").len() <= 1
}

impl Qts {
    /// Whether what listens on this port of 127.0.0.1 is a process of root.
    pub(crate) fn trust(&self, port: u16) -> Result<(), Distrust> {
        let proc = self.path("/proc");
        let table = |name| fs::read_to_string(proc.join("net").join(name));
        let v4 = table("tcp").map_err(|_| Distrust::Unknown)?;
        // Missing when the system has no IPv6
        let v6 = table("tcp6").unwrap_or_default();
        let found = reached(listeners(&v4).chain(listeners(&v6)).collect(), port);
        if found.is_empty() {
            return Err(Distrust::Nobody);
        }
        for listener in found {
            if listener.uid != 0 {
                return Err(Distrust::User(listener.uid));
            }
            // Looking through all processes is slow, and the socket stays the
            // same until QTS restarts its server
            let known = crate::lock(&self.0.trusted).get(&port) == Some(&listener.socket);
            if !known {
                if !held_by_root(&proc, listener.socket) {
                    return Err(Distrust::Process);
                }
                crate::lock(&self.0.trusted).insert(port, listener.socket);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";

    /// A table with these addresses as the system writes them, users and
    /// sockets.
    fn table(rows: &[(&str, &str, u32, u64)]) -> String {
        rows.iter().fold(HEAD.to_owned(), |table, (local, state, uid, socket)| {
            table
                + &format!(
                    "   1: {local} 00000000:0000 {state} 00000000:00000000 00:00000000 00000000 {uid:5}        0 {socket} 1 0 100 0 0 10 0\n"
                )
        })
    }

    fn users(rows: &[(&str, &str, u32, u64)], port: u16) -> Vec<u32> {
        let found = reached(listeners(&table(rows)).collect(), port);
        found.iter().map(|listener| listener.uid).collect()
    }

    #[test]
    fn the_most_exact_address_gets_the_connection() {
        // 127.0.0.1, 0.0.0.0, ::, ::ffff:127.0.0.1 and 192.0.2.1 at port 58080
        let v6 = "00000000000000000000000000000000:E2E0";
        let mapped = "0000000000000000FFFF00000100007F:E2E0";
        assert_eq!(users(&[("0100007F:E2E0", "0A", 7, 1)], 58080), [7]);
        assert_eq!(users(&[("00000000:E2E0", "0A", 7, 1)], 58080), [7]);
        assert_eq!(users(&[(v6, "0A", 7, 1)], 58080), [7]);
        assert_eq!(users(&[(mapped, "0A", 7, 1)], 58080), [7]);
        assert_eq!(
            users(&[(v6, "0A", 7, 1), ("0100007F:E2E0", "0A", 0, 2)], 58080),
            [0]
        );
        assert_eq!(
            users(&[(v6, "0A", 7, 1), ("00000000:E2E0", "0A", 0, 2)], 58080),
            [7, 0]
        );
    }

    #[test]
    fn others_do_not_count() {
        // Another port, another address, a connection
        let rows = [
            ("0100007F:E2E1", "0A", 7, 1),
            ("010200C0:E2E0", "0A", 7, 2),
            ("0100007F:E2E0", "01", 0, 3),
        ];
        assert_eq!(users(&rows, 58080), [0; 0]);
    }

    /// Only looks at `/proc`; nothing is connected to. For a NAS, or a
    /// container that shares its processes and its network.
    #[test]
    #[ignore = "needs QTS"]
    fn the_login_server_of_this_nas() {
        let qts = Qts::default();
        for what in ["looked for", "known"] {
            let start = std::time::Instant::now();
            assert_eq!(qts.trust(58080), Ok(()));
            println!("{what}: {:?}", start.elapsed());
        }
        println!("8080: {:?}", qts.trust(8080));
        println!("1: {:?}", qts.trust(1));
    }
}
