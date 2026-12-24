use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// The address a host names by itself, without a resolver: an IP address, or
/// IPv4 in any form the C library takes as one (`2130706433`, `0x7f.1` and
/// `127.1` are all 127.0.0.1), as the engines would connect to it. An
/// IPv4-mapped address is the IPv4 address it carries. `None` for a name.
pub fn host_ip(host: &str) -> Option<IpAddr> {
    match host.parse::<IpAddr>() {
        Ok(ip) => Some(ip.to_canonical()),
        Err(_) => aton(host).map(IpAddr::V4),
    }
}

/// The rules of `inet_aton`: one to four parts, each decimal, octal (a leading
/// 0) or hexadecimal (0x), the last one filling the bytes that are left.
fn aton(host: &str) -> Option<Ipv4Addr> {
    let parts: Vec<u32> = host.split('.').map(aton_part).collect::<Option<_>>()?;
    let (last, first) = parts.split_last()?;
    if first.len() > 3 || u64::from(*last) >= 1 << (8 * (4 - first.len())) {
        return None;
    }
    let mut ip = *last;
    for (i, part) in first.iter().enumerate() {
        ip |= u32::from(u8::try_from(*part).ok()?) << (24 - 8 * i);
    }
    Some(ip.into())
}

fn aton_part(part: &str) -> Option<u32> {
    let (radix, digits) = match part.as_bytes() {
        [b'0', b'x' | b'X', ..] => (16, &part[2..]),
        [b'0', _, ..] => (8, &part[1..]),
        _ => (10, part),
    };
    // from_str_radix would take a sign
    if !digits.bytes().all(|c| char::from(c).is_digit(radix)) {
        return None;
    }
    u32::from_str_radix(digits, radix).ok()
}

/// `localhost`, a name under it, or no name at all: never asked of a resolver.
pub(crate) fn is_local_name(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    host.is_empty() || host == "localhost" || host.ends_with(".localhost")
}

/// Loopback, link-local, unspecified and multicast addresses: on every machine
/// they lead to itself or to its neighbours.
pub(crate) fn is_local(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() || ip.is_multicast()
        }
        IpAddr::V6(ip) => {
            ip.is_loopback()
                || ip.is_unicast_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
        }
    }
}

fn is_private(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_private(),
        IpAddr::V6(ip) => ip.is_unique_local(),
    }
}

/// Whether a host can be named in a public list: no address of a private
/// network, no local address in any spelling, and not localhost. Names are not
/// resolved.
pub fn is_public_host(host: &str) -> bool {
    match host_ip(host) {
        Some(ip) => !is_local(ip) && !is_private(ip),
        None => !host
            .strip_suffix('.')
            .unwrap_or(host)
            .eq_ignore_ascii_case("localhost"),
    }
}

/// Ranges without public hosts: private, shared, documentation, benchmark and
/// reserved ones, and those that lead into some other network.
const NOT_PUBLIC_V4: [(Ipv4Addr, u32); 15] = [
    (Ipv4Addr::new(0, 0, 0, 0), 8),       // this network
    (Ipv4Addr::new(10, 0, 0, 0), 8),      // private
    (Ipv4Addr::new(100, 64, 0, 0), 10),   // carrier-grade NAT
    (Ipv4Addr::new(127, 0, 0, 0), 8),     // loopback
    (Ipv4Addr::new(169, 254, 0, 0), 16),  // link-local
    (Ipv4Addr::new(172, 16, 0, 0), 12),   // private
    (Ipv4Addr::new(192, 0, 0, 0), 24),    // IETF protocol assignments
    (Ipv4Addr::new(192, 0, 2, 0), 24),    // documentation
    (Ipv4Addr::new(192, 88, 99, 0), 24),  // 6to4 relays
    (Ipv4Addr::new(192, 168, 0, 0), 16),  // private
    (Ipv4Addr::new(198, 18, 0, 0), 15),   // benchmarks
    (Ipv4Addr::new(198, 51, 100, 0), 24), // documentation
    (Ipv4Addr::new(203, 0, 113, 0), 24),  // documentation
    (Ipv4Addr::new(224, 0, 0, 0), 4),     // multicast
    (Ipv4Addr::new(240, 0, 0, 0), 4),     // reserved, broadcast
];

const NOT_PUBLIC_V6: [(Ipv6Addr, u32); 12] = [
    (Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 0), 96), // unspecified, loopback, IPv4-compatible
    (Ipv6Addr::new(0, 0, 0, 0, 0xffff, 0, 0, 0), 96), // IPv4-translated
    (Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, 0, 0), 96), // NAT64
    (Ipv6Addr::new(0x64, 0xff9b, 1, 0, 0, 0, 0, 0), 48), // local NAT64
    (Ipv6Addr::new(0x100, 0, 0, 0, 0, 0, 0, 0), 64), // discard
    (Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 23), // IETF protocol assignments, Teredo
    (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0), 32), // documentation
    (Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16), // 6to4
    (Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0), 7), // unique local
    (Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0), 10), // link-local
    (Ipv6Addr::new(0xfec0, 0, 0, 0, 0, 0, 0, 0), 10), // site-local
    (Ipv6Addr::new(0xff00, 0, 0, 0, 0, 0, 0, 0), 8), // multicast
];

/// Whether this is the address of a public host, as far as the number tells.
pub(crate) fn is_public(ip: IpAddr) -> bool {
    let inside = |net: IpAddr, bits| Block { net, bits }.contains(ip);
    !NOT_PUBLIC_V4
        .iter()
        .any(|(net, bits)| inside((*net).into(), *bits))
        && !NOT_PUBLIC_V6
            .iter()
            .any(|(net, bits)| inside((*net).into(), *bits))
}

/// A range of addresses, `10.0.0.0/8`.
pub(crate) struct Block {
    net: IpAddr,
    bits: u32,
}

impl Block {
    pub(crate) fn parse(text: &str) -> Option<Block> {
        let (net, bits) = text.split_once('/')?;
        let net: IpAddr = net.parse().ok()?;
        if bits.is_empty() || !bits.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let bits: u32 = bits.parse().ok()?;
        match net {
            IpAddr::V4(_) => (bits <= 32).then_some(Block { net, bits }),
            // A range inside the IPv4-mapped one is a range of IPv4 addresses
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) if (96..=128).contains(&bits) => Some(Block {
                    net: v4.into(),
                    bits: bits - 96,
                }),
                _ => (bits <= 128).then_some(Block { net, bits }),
            },
        }
    }

    pub(crate) fn contains(&self, ip: IpAddr) -> bool {
        match (self.net, ip.to_canonical()) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let other = net.to_bits() ^ ip.to_bits();
                other.checked_shr(32 - self.bits).unwrap_or(0) == 0
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let other = net.to_bits() ^ ip.to_bits();
                other.checked_shr(128 - self.bits).unwrap_or(0) == 0
            }
            _ => false,
        }
    }
}

/// The order in which addresses are tried (RFC 8305): the families take turns,
/// starting with that of the first address. The resolver has sorted them, and
/// puts IPv4 first where IPv6 has no global address.
pub(crate) fn interleave(addresses: &[IpAddr]) -> Vec<IpAddr> {
    let v4 = |ip: &IpAddr| ip.to_canonical().is_ipv4();
    let Some(first) = addresses.first() else {
        return Vec::new();
    };
    let (one, other): (Vec<IpAddr>, Vec<IpAddr>) =
        addresses.iter().partition(|ip| v4(ip) == v4(first));
    let mut out = Vec::with_capacity(addresses.len());
    let (mut one, mut other) = (one.into_iter(), other.into_iter());
    while out.len() < addresses.len() {
        out.extend(one.next());
        out.extend(other.next());
    }
    out
}
