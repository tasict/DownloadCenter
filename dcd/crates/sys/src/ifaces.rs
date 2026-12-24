use std::ffi::CStr;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};
use std::os::fd::AsRawFd;
use std::ptr;

/// The addresses of every network interface of this machine, the loopback
/// ones included.
pub fn interface_addresses() -> io::Result<Vec<IpAddr>> {
    let mut head = ptr::null_mut();
    // SAFETY: getifaddrs writes a list it allocated into `head`, or leaves it
    // alone and reports an error.
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let list = List(head);
    let mut out = Vec::new();
    let mut at = list.0;
    while !at.is_null() {
        // SAFETY: `at` is an entry of the list, which lives until `list` is
        // dropped; nothing changes it.
        let entry = unsafe { &*at };
        // SAFETY: ifa_addr is null or points to an address that lives as long
        // as the list.
        out.extend(unsafe { address(entry.ifa_addr) });
        at = entry.ifa_next;
    }
    Ok(out)
}

struct List(*mut libc::ifaddrs);

impl Drop for List {
    fn drop(&mut self) {
        // SAFETY: the pointer came from getifaddrs, is freed only here, and
        // no reference into the list outlives `interface_addresses`.
        unsafe { libc::freeifaddrs(self.0) }
    }
}

/// The names of the network interfaces, also of those without an address.
pub fn interface_names() -> io::Result<Vec<String>> {
    // SAFETY: takes nothing; null is an error
    let list = unsafe { libc::if_nameindex() };
    if list.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mut names = Vec::new();
    let mut at = list;
    // SAFETY: the list ends with an entry without a name, and every name before
    // it is a string; nobody changes them before they are freed, once
    unsafe {
        while !(*at).if_name.is_null() {
            let name = CStr::from_ptr((*at).if_name);
            names.push(name.to_string_lossy().into_owned());
            at = at.add(1);
        }
        libc::if_freenameindex(list);
    }
    Ok(names)
}

/// Lets a process talk to itself over the network: a new network namespace has
/// its loopback interface switched off.
pub fn enable_loopback() -> io::Result<()> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    // SAFETY: made of numbers, for which zeros are values
    let mut request: libc::ifreq = unsafe { std::mem::zeroed() };
    for (to, from) in request.ifr_name.iter_mut().zip(*b"lo") {
        *to = from as libc::c_char;
    }
    // SAFETY: both calls get a request of the size they expect with a name that
    // ends with a zero; the first one writes the flags that are changed then
    let failed = unsafe {
        libc::ioctl(
            socket.as_raw_fd(),
            libc::SIOCGIFFLAGS as _,
            &raw mut request,
        ) != 0
            || {
                request.ifr_ifru.ifru_flags |= libc::IFF_UP as libc::c_short;
                libc::ioctl(
                    socket.as_raw_fd(),
                    libc::SIOCSIFFLAGS as _,
                    &raw const request,
                ) != 0
            }
    };
    if failed {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The IP address in a socket address, `None` for other families.
///
/// # Safety
///
/// `sa` is null or points to a socket address of the size its family has.
unsafe fn address(sa: *const libc::sockaddr) -> Option<IpAddr> {
    if sa.is_null() {
        return None;
    }
    // SAFETY: not null, so it points to at least a family.
    let family = unsafe { (*sa).sa_family };
    match i32::from(family) {
        libc::AF_INET => {
            // SAFETY: the family says that this is a sockaddr_in. Read as a
            // copy, since nothing promises its alignment.
            let sin = unsafe { ptr::read_unaligned(sa.cast::<libc::sockaddr_in>()) };
            Some(Ipv4Addr::from(sin.sin_addr.s_addr.to_ne_bytes()).into())
        }
        libc::AF_INET6 => {
            // SAFETY: as above, a sockaddr_in6.
            let sin6 = unsafe { ptr::read_unaligned(sa.cast::<libc::sockaddr_in6>()) };
            Some(Ipv6Addr::from(sin6.sin6_addr.s6_addr).into())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let names = interface_names().unwrap();
        assert!(names.iter().any(|name| name == "lo"), "{names:?}");
        for name in names {
            let folder = format!("/sys/class/net/{name}");
            assert!(std::fs::exists(&folder).unwrap(), "{folder}");
        }
    }

    #[test]
    fn loopback_is_among_them() {
        let all = interface_addresses().unwrap();
        assert!(all.contains(&IpAddr::V4(Ipv4Addr::LOCALHOST)), "{all:?}");
        // As the kernel lists the IPv6 ones
        for line in std::fs::read_to_string("/proc/net/if_inet6")
            .unwrap_or_default()
            .lines()
        {
            let hex = line.split_whitespace().next().unwrap();
            let ip = Ipv6Addr::from(u128::from_str_radix(hex, 16).unwrap());
            assert!(all.contains(&IpAddr::V6(ip)), "{ip} not in {all:?}");
        }
    }
}
