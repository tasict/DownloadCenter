use std::fmt;
use std::net::IpAddr;

use dcd_compat::text::lossy;

/// The address a request came from. It is shown as it was written and
/// compared by what it means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    text: String,
    ip: Option<IpAddr>,
}

/// What failures are counted by. A single machine has a whole network of
/// 64 bits to choose its IPv6 address from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Origin {
    V4([u8; 4]),
    V6([u8; 8]),
    /// No address at all.
    Unknown,
}

impl Address {
    /// What a header says, if it is an address.
    pub(crate) fn parse(text: &[u8]) -> Option<Address> {
        let text = lossy(text);
        let ip = text.parse().ok()?;
        Some(Address {
            text: text.into_owned(),
            ip: Some(ip),
        })
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub(crate) fn origin(&self) -> Origin {
        match self.ip.map(|ip| ip.to_canonical()) {
            None => Origin::Unknown,
            Some(IpAddr::V4(ip)) => Origin::V4(ip.octets()),
            Some(IpAddr::V6(ip)) => {
                let [a, b, c, d, e, f, g, h, ..] = ip.octets();
                Origin::V6([a, b, c, d, e, f, g, h])
            }
        }
    }

    /// Whether failures are held against it. When the web server cannot be
    /// believed every request seems to come from this machine, and then one
    /// client must not lock out all others.
    pub(crate) fn countable(&self) -> bool {
        self.ip.is_some_and(|ip| !ip.to_canonical().is_loopback())
    }

    /// Whether a list of addresses and networks has this one.
    pub(crate) fn is_in(&self, list: &[String]) -> bool {
        let Some(ip) = self.ip else { return false };
        let ip = ip.to_canonical();
        list.iter().any(|entry| match Network::parse(entry) {
            Some(network) => network.contains(ip),
            None => entry
                .parse()
                .is_ok_and(|entry: IpAddr| entry.to_canonical() == ip),
        })
    }
}

impl From<IpAddr> for Address {
    fn from(ip: IpAddr) -> Address {
        let ip = ip.to_canonical();
        Address {
            text: ip.to_string(),
            ip: Some(ip),
        }
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// Whether this can be an entry of a token's list.
pub(crate) fn valid_entry(entry: &str) -> bool {
    Network::parse(entry).is_some() || entry.parse::<IpAddr>().is_ok()
}

/// A network like `192.0.2.0/24`.
struct Network {
    first: IpAddr,
    bits: u32,
}

impl Network {
    fn parse(text: &str) -> Option<Network> {
        let (ip, bits) = text.split_once('/')?;
        if bits.is_empty() || !bits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let (ip, bits): (IpAddr, u32) = (ip.parse().ok()?, bits.parse().ok()?);
        let first = first(ip, bits)?;
        // One inside the IPv4 part of IPv6 is a network of IPv4
        match first.to_canonical() {
            v4 @ IpAddr::V4(_) if first.is_ipv6() => Some(Network {
                first: v4,
                bits: bits.checked_sub(96)?,
            }),
            first => Some(Network { first, bits }),
        }
    }

    fn contains(&self, ip: IpAddr) -> bool {
        self.first.is_ipv4() == ip.is_ipv4() && first(ip, self.bits) == Some(self.first)
    }
}

/// The first address of the network an address is in.
fn first(ip: IpAddr, bits: u32) -> Option<IpAddr> {
    match ip {
        IpAddr::V4(ip) => {
            let rest = 32u32.checked_sub(bits)?;
            let mask = u32::MAX.checked_shl(rest).unwrap_or(0);
            Some(IpAddr::V4((ip.to_bits() & mask).into()))
        }
        IpAddr::V6(ip) => {
            let rest = 128u32.checked_sub(bits)?;
            let mask = u128::MAX.checked_shl(rest).unwrap_or(0);
            Some(IpAddr::V6((ip.to_bits() & mask).into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_addresses_of_a_token() {
        for case in crate::vectors::cases("token-address") {
            let text = case.input["address"].as_str().unwrap();
            let address = Address::parse(text.as_bytes()).unwrap_or(Address {
                text: text.into(),
                ip: None,
            });
            let list = case.input["allowed"].as_array().unwrap();
            let list: Vec<String> = list.iter().map(|a| a.as_str().unwrap().into()).collect();
            let want = case.output.unwrap();
            assert_eq!(address.is_in(&list), want["passes"], "{}", case.name);
            assert_eq!(
                address.countable(),
                want["failures_counted"],
                "{}",
                case.name
            );
        }
    }

    #[test]
    fn whom_failures_are_held_against() {
        let origin = |text: &str| Address::parse(text.as_bytes()).unwrap().origin();
        assert_eq!(origin("192.0.2.1"), origin("::ffff:192.0.2.1"));
        assert_ne!(origin("192.0.2.1"), origin("192.0.2.2"));
        assert_eq!(origin("2001:db8:1:2::1"), origin("2001:db8:1:2:ffff::7"));
        assert_ne!(origin("2001:db8:1:2::1"), origin("2001:db8:1:3::1"));
    }
}
