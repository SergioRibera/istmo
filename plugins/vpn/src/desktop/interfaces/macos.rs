//! macOS: `getifaddrs` lists every interface (an `AF_LINK` entry with its
//! index and `if_data`) and address; `SIOCGIFAFLAG_IN6` adds the flags of
//! each IPv6 address and `SIOCGIFMEDIA` tells Wi-Fi interfaces apart.

use std::ffi::CStr;
use std::io;
use std::net::IpAddr;
use std::os::fd::{AsRawFd, OwnedFd};

use super::darwin::{self, AF_INET, AF_INET6, AF_LINK};
use super::{AddrFlags, InterfaceAddress, InterfacesError, LinkFlags, NetworkInterface};
use crate::desktop::tun::unix::control_socket;
use crate::desktop::{Interface, IpPrefix};

/// The list `getifaddrs` returned, freed on drop.
struct IfAddrs(*mut libc::ifaddrs);

impl IfAddrs {
    fn new() -> io::Result<Self> {
        let mut head = std::ptr::null_mut();
        // SAFETY: `head` is writable; on success it owns a list freed by
        // `freeifaddrs` in `drop`.
        if unsafe { libc::getifaddrs(&raw mut head) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(head))
    }

    fn iter(&self) -> impl Iterator<Item = &libc::ifaddrs> {
        // SAFETY: the list stays valid and unmodified while `self` lives.
        let first = unsafe { self.0.as_ref() };
        std::iter::successors(first, |entry| {
            // SAFETY: as above; `ifa_next` is null or the next entry.
            unsafe { entry.ifa_next.as_ref() }
        })
    }
}

impl Drop for IfAddrs {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` came from `getifaddrs` and is freed once.
            unsafe { libc::freeifaddrs(self.0) };
        }
    }
}

/// The bytes of a socket address (`sa_len` of them), empty for null.
///
/// # Safety
///
/// `sockaddr` is null or points to a socket address of at least `sa_len`
/// bytes that outlives the returned slice.
unsafe fn sockaddr_bytes<'a>(sockaddr: *const libc::sockaddr) -> &'a [u8] {
    // SAFETY: the caller guarantees null or a valid socket address.
    let Some(header) = (unsafe { sockaddr.as_ref() }) else {
        return &[];
    };
    let len = usize::from(header.sa_len);
    if len < 2 {
        return &[];
    }
    // SAFETY: the address spans `sa_len` bytes, per the caller.
    unsafe { std::slice::from_raw_parts(sockaddr.cast::<u8>(), len) }
}

/// An interface being assembled from its `getifaddrs` entries.
struct Entry {
    name: String,
    index: u32,
    flags: LinkFlags,
    mtu: u32,
    addresses: Vec<InterfaceAddress>,
}

pub(super) fn list() -> Result<Vec<NetworkInterface>, InterfacesError> {
    let list = IfAddrs::new().map_err(|source| InterfacesError::os("getifaddrs", source))?;
    // Flags and media are best effort: without the sockets, addresses
    // carry no IPv6 flags and no interface is marked wireless.
    let inet6 = control_socket(libc::AF_INET6)
        .inspect_err(|error| tracing::debug!(%error, "no AF_INET6 socket for address flags"))
        .ok();
    let inet = control_socket(libc::AF_INET)
        .inspect_err(|error| tracing::debug!(%error, "no AF_INET socket for media"))
        .ok();

    let mut entries: Vec<Entry> = Vec::new();
    for ifa in list.iter() {
        if ifa.ifa_name.is_null() {
            continue;
        }
        // SAFETY: a non-null `ifa_name` is a NUL-terminated string owned
        // by the list.
        let name = unsafe { CStr::from_ptr(ifa.ifa_name) }
            .to_string_lossy()
            .into_owned();
        if !entries.iter().any(|entry| entry.name == name) {
            entries.push(Entry {
                name: name.clone(),
                index: 0,
                flags: darwin::link_flags(ifa.ifa_flags),
                mtu: 0,
                addresses: Vec::new(),
            });
        }
        let Some(entry) = entries.iter_mut().find(|entry| entry.name == name) else {
            continue;
        };
        // SAFETY: the list's socket addresses are null or valid for
        // `sa_len` bytes while `list` lives.
        let address = unsafe { sockaddr_bytes(ifa.ifa_addr) };
        match darwin::family(address) {
            Some(AF_LINK) => {
                if let Some(index) = darwin::link_index(address) {
                    entry.index = u32::from(index);
                }
                // SAFETY: the `ifa_data` of an AF_LINK entry is null or
                // its `struct if_data`.
                if let Some(data) = unsafe { ifa.ifa_data.cast::<libc::if_data>().as_ref() } {
                    entry.mtu = data.ifi_mtu;
                }
            }
            Some(AF_INET | AF_INET6) => {
                let Some((ip, _scope)) = darwin::sockaddr_ip(address) else {
                    continue;
                };
                // SAFETY: as for `ifa_addr`.
                let netmask = unsafe { sockaddr_bytes(ifa.ifa_netmask) };
                let Ok(prefix) = IpPrefix::new(ip, darwin::netmask_len(netmask, ip.is_ipv6()))
                else {
                    continue;
                };
                let flags = match (ip, &inet6) {
                    (IpAddr::V6(v6), Some(socket)) => {
                        address_flags(socket, &entry.name, v6).unwrap_or_default()
                    }
                    _ => AddrFlags::default(),
                };
                entry.addresses.push(InterfaceAddress::new(prefix, flags));
            }
            _ => {}
        }
    }

    Ok(entries
        .into_iter()
        .filter_map(|entry| {
            let index = match entry.index {
                0 => crate::desktop::tun::lookup_interface(&entry.name)
                    .ok()?
                    .index(),
                index => index,
            };
            let wireless = inet
                .as_ref()
                .is_some_and(|socket| is_wireless(socket, &entry.name));
            Some(NetworkInterface::new(
                Interface {
                    name: entry.name,
                    index,
                },
                entry.flags.with_if(LinkFlags::WIRELESS, wireless),
                entry.mtu,
                entry.addresses,
            ))
        })
        .collect())
}

/// `SIOCGIFAFLAG_IN6` for `addr` on `name`; `None` when the kernel
/// refuses (the address went away meanwhile).
fn address_flags(socket: &OwnedFd, name: &str, addr: std::net::Ipv6Addr) -> Option<AddrFlags> {
    let mut request = darwin::in6_flags_request(name, addr);
    // SAFETY: `socket` is open and `request` is a live `struct in6_ifreq`
    // of the size the request code encodes.
    let rc = unsafe {
        libc::ioctl(
            socket.as_raw_fd(),
            darwin::SIOCGIFAFLAG_IN6 as libc::c_ulong,
            request.as_mut_ptr(),
        )
    };
    if rc < 0 {
        tracing::debug!(
            interface = name,
            error = %io::Error::last_os_error(),
            "SIOCGIFAFLAG_IN6 failed"
        );
        return None;
    }
    Some(darwin::in6_flags(&request))
}

/// `SIOCGIFMEDIA` for `name`; interfaces without media (loopback,
/// `utun`) refuse it and are not wireless.
fn is_wireless(socket: &OwnedFd, name: &str) -> bool {
    let mut request = darwin::ifmediareq(name);
    // SAFETY: `socket` is open and `request` is a live `struct
    // ifmediareq` of the size the request code encodes, with no media
    // list for the kernel to fill.
    let rc = unsafe {
        libc::ioctl(
            socket.as_raw_fd(),
            darwin::SIOCGIFMEDIA as libc::c_ulong,
            request.as_mut_ptr(),
        )
    };
    rc >= 0 && darwin::media_is_wireless(&request)
}
