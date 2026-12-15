//! Byte layouts of the Darwin interface `ioctl` requests and routing
//! socket messages, built as plain bytes so they are checked on every
//! host (the structures are those of `<net/if.h>`, `<netinet6/in6_var.h>`
//! and `<net/route.h>` on 64-bit macOS).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::desktop::IpPrefix;

pub(crate) const AF_INET: u8 = 2;
pub(crate) const AF_LINK: u8 = 18;
pub(crate) const AF_INET6: u8 = 30;

/// `_IOW('i', 26, struct ifaliasreq)` (64 bytes).
pub(crate) const SIOCAIFADDR: u64 = 0x8040_691a;
/// `_IOW('i', 25, struct ifreq)` (32 bytes).
pub(crate) const SIOCDIFADDR: u64 = 0x8020_6919;
/// `_IOW('i', 26, struct in6_aliasreq)` (128 bytes).
pub(crate) const SIOCAIFADDR_IN6: u64 = 0x8080_691a;
/// `_IOW('i', 25, struct in6_ifreq)` (288 bytes).
pub(crate) const SIOCDIFADDR_IN6: u64 = 0x8120_6919;

const IFNAMSIZ: usize = 16;
const SOCKADDR_IN: usize = 16;
const SOCKADDR_IN6: usize = 28;
const SOCKADDR_DL: usize = 20;
pub(crate) const IFALIASREQ: usize = IFNAMSIZ + 3 * SOCKADDR_IN;
pub(crate) const IFREQ: usize = 32;
pub(crate) const IN6_ALIASREQ: usize = 128;
pub(crate) const IN6_IFREQ: usize = 288;
/// `IN6_IFF_NODAD`.
const IN6_IFF_NODAD: u32 = 0x0020;
/// `ND6_INFINITE_LIFETIME`.
const INFINITE_LIFETIME: u32 = u32::MAX;

/// `RTM_VERSION`, `RTM_ADD`, `RTM_DELETE`.
const RTM_VERSION: u8 = 5;
pub(crate) const RTM_ADD: u8 = 1;
pub(crate) const RTM_DELETE: u8 = 2;
const RTF_UP: i32 = 0x1;
const RTF_HOST: i32 = 0x4;
const RTF_STATIC: i32 = 0x800;
const RTA_DST: i32 = 0x1;
const RTA_GATEWAY: i32 = 0x2;
const RTA_NETMASK: i32 = 0x4;
/// `sizeof(struct rt_msghdr)`: header fields plus 56 bytes of metrics.
pub(crate) const RT_MSGHDR: usize = 92;

fn name_bytes(out: &mut [u8], name: &str) {
    let bytes = name.as_bytes();
    let len = bytes.len().min(IFNAMSIZ - 1);
    out[..len].copy_from_slice(&bytes[..len]);
}

/// `struct sockaddr_in`.
fn sockaddr_in(addr: Ipv4Addr) -> [u8; SOCKADDR_IN] {
    let mut out = [0u8; SOCKADDR_IN];
    out[0] = 16;
    out[1] = AF_INET;
    out[4..8].copy_from_slice(&addr.octets());
    out
}

/// `struct sockaddr_in6`.
fn sockaddr_in6(addr: Ipv6Addr) -> [u8; SOCKADDR_IN6] {
    let mut out = [0u8; SOCKADDR_IN6];
    out[0] = 28;
    out[1] = AF_INET6;
    out[8..24].copy_from_slice(&addr.octets());
    out
}

/// `struct sockaddr_dl` naming interface `index`.
fn sockaddr_dl(index: u16) -> [u8; SOCKADDR_DL] {
    let mut out = [0u8; SOCKADDR_DL];
    out[0] = 20;
    out[1] = AF_LINK;
    out[2..4].copy_from_slice(&index.to_ne_bytes());
    out
}

fn mask_v4(len: u8) -> Ipv4Addr {
    Ipv4Addr::from(u32::MAX.checked_shl(32 - u32::from(len)).unwrap_or(0))
}

fn mask_v6(len: u8) -> Ipv6Addr {
    Ipv6Addr::from(u128::MAX.checked_shl(128 - u32::from(len)).unwrap_or(0))
}

/// `struct ifaliasreq` adding `addr/len` to point-to-point interface
/// `name` (the destination is the address itself, as for `utun`).
pub(crate) fn ifaliasreq(name: &str, addr: Ipv4Addr, len: u8) -> [u8; IFALIASREQ] {
    let mut out = [0u8; IFALIASREQ];
    name_bytes(&mut out[..IFNAMSIZ], name);
    out[16..32].copy_from_slice(&sockaddr_in(addr));
    out[32..48].copy_from_slice(&sockaddr_in(addr));
    out[48..64].copy_from_slice(&sockaddr_in(mask_v4(len)));
    out
}

/// `struct ifreq` naming `addr` for `SIOCDIFADDR`.
pub(crate) fn ifreq_addr(name: &str, addr: Ipv4Addr) -> [u8; IFREQ] {
    let mut out = [0u8; IFREQ];
    name_bytes(&mut out[..IFNAMSIZ], name);
    out[16..32].copy_from_slice(&sockaddr_in(addr));
    out
}

/// `struct in6_aliasreq` adding `addr/len` without duplicate address
/// detection and with infinite lifetimes.
pub(crate) fn in6_aliasreq(name: &str, addr: Ipv6Addr, len: u8) -> [u8; IN6_ALIASREQ] {
    let mut out = [0u8; IN6_ALIASREQ];
    name_bytes(&mut out[..IFNAMSIZ], name);
    out[16..44].copy_from_slice(&sockaddr_in6(addr));
    // ifra_dstaddr (44..72) stays empty.
    out[72..100].copy_from_slice(&sockaddr_in6(mask_v6(len)));
    out[100..104].copy_from_slice(&IN6_IFF_NODAD.to_ne_bytes());
    // in6_addrlifetime: expire, preferred (time_t), vltime, pltime.
    out[120..124].copy_from_slice(&INFINITE_LIFETIME.to_ne_bytes());
    out[124..128].copy_from_slice(&INFINITE_LIFETIME.to_ne_bytes());
    out
}

/// `struct in6_ifreq` naming `addr` for `SIOCDIFADDR_IN6`.
pub(crate) fn in6_ifreq(name: &str, addr: Ipv6Addr) -> [u8; IN6_IFREQ] {
    let mut out = [0u8; IN6_IFREQ];
    name_bytes(&mut out[..IFNAMSIZ], name);
    out[16..44].copy_from_slice(&sockaddr_in6(addr));
    out
}

/// A routing socket message adding or deleting `route` through interface
/// `index`: destination, the interface's link address as gateway, and the
/// netmask (left out for host routes).
pub(crate) fn route_message(kind: u8, seq: i32, pid: i32, index: u16, route: IpPrefix) -> Vec<u8> {
    let host = match route.addr() {
        IpAddr::V4(_) => route.prefix_len() == 32,
        IpAddr::V6(_) => route.prefix_len() == 128,
    };
    let mut addrs = RTA_DST | RTA_GATEWAY;
    let mut body = Vec::with_capacity(3 * SOCKADDR_IN6);
    let (destination, mask): (Vec<u8>, Vec<u8>) = match route.network() {
        IpAddr::V4(v4) => (
            sockaddr_in(v4).to_vec(),
            sockaddr_in(mask_v4(route.prefix_len())).to_vec(),
        ),
        IpAddr::V6(v6) => (
            sockaddr_in6(v6).to_vec(),
            sockaddr_in6(mask_v6(route.prefix_len())).to_vec(),
        ),
    };
    body.extend_from_slice(&destination);
    body.extend_from_slice(&sockaddr_dl(index));
    if !host {
        addrs |= RTA_NETMASK;
        body.extend_from_slice(&mask);
    }
    let mut flags = RTF_UP | RTF_STATIC;
    if host {
        flags |= RTF_HOST;
    }
    let total = RT_MSGHDR + body.len();
    let mut out = vec![0u8; RT_MSGHDR];
    out[0..2].copy_from_slice(&u16::try_from(total).unwrap_or(u16::MAX).to_ne_bytes());
    out[2] = RTM_VERSION;
    out[3] = kind;
    out[4..6].copy_from_slice(&index.to_ne_bytes());
    out[8..12].copy_from_slice(&flags.to_ne_bytes());
    out[12..16].copy_from_slice(&addrs.to_ne_bytes());
    out[16..20].copy_from_slice(&pid.to_ne_bytes());
    out[20..24].copy_from_slice(&seq.to_ne_bytes());
    out.extend_from_slice(&body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_sizes_match_the_request_codes() {
        // The size is bits 16..29 of an _IOW request.
        let size = |request: u64| usize::try_from((request >> 16) & 0x1fff).unwrap();
        assert_eq!(size(SIOCAIFADDR), IFALIASREQ);
        assert_eq!(size(SIOCDIFADDR), IFREQ);
        assert_eq!(size(SIOCAIFADDR_IN6), IN6_ALIASREQ);
        assert_eq!(size(SIOCDIFADDR_IN6), IN6_IFREQ);
    }

    #[test]
    fn builds_alias_requests() {
        let v4 = ifaliasreq("utun4", Ipv4Addr::new(100, 64, 0, 7), 10);
        assert_eq!(&v4[..5], b"utun4");
        assert_eq!(&v4[16..18], &[16, AF_INET]);
        assert_eq!(&v4[20..24], &[100, 64, 0, 7]);
        assert_eq!(&v4[36..40], &[100, 64, 0, 7]);
        assert_eq!(&v4[52..56], &[255, 192, 0, 0]);

        let v6 = in6_aliasreq("utun4", "fd00::7".parse().unwrap(), 128);
        assert_eq!(&v6[16..18], &[28, AF_INET6]);
        assert_eq!(v6[24], 0xfd);
        assert_eq!(&v6[72..74], &[28, AF_INET6]);
        assert!(v6[80..96].iter().all(|&b| b == 0xff));
        assert_eq!(
            u32::from_ne_bytes(v6[100..104].try_into().unwrap()),
            IN6_IFF_NODAD
        );
        assert_eq!(&v6[120..128], &[0xff; 8]);

        let del4 = ifreq_addr("utun4", Ipv4Addr::new(100, 64, 0, 7));
        assert_eq!(&del4[16..24], &[16, AF_INET, 0, 0, 100, 64, 0, 7]);
        let del6 = in6_ifreq("utun4", "fd00::7".parse().unwrap());
        assert_eq!(&del6[16..18], &[28, AF_INET6]);
        assert_eq!(del6[39], 7);
    }

    #[test]
    fn builds_route_messages() {
        let net = route_message(RTM_ADD, 7, 42, 9, "100.64.0.0/10".parse().unwrap());
        assert_eq!(net.len(), RT_MSGHDR + 16 + 20 + 16);
        assert_eq!(usize::from(u16::from_ne_bytes([net[0], net[1]])), net.len());
        assert_eq!(net[2], RTM_VERSION);
        assert_eq!(net[3], RTM_ADD);
        assert_eq!(
            i32::from_ne_bytes(net[12..16].try_into().unwrap()),
            RTA_DST | RTA_GATEWAY | RTA_NETMASK
        );
        assert_eq!(&net[RT_MSGHDR + 4..RT_MSGHDR + 8], &[100, 64, 0, 0]);
        assert_eq!(net[RT_MSGHDR + 17], AF_LINK);
        assert_eq!(
            &net[RT_MSGHDR + 36 + 4..RT_MSGHDR + 36 + 8],
            &[255, 192, 0, 0]
        );

        let host = route_message(RTM_DELETE, 8, 42, 9, "fd00::1/128".parse().unwrap());
        assert_eq!(host.len(), RT_MSGHDR + 28 + 20);
        let flags = i32::from_ne_bytes(host[8..12].try_into().unwrap());
        assert_ne!(flags & RTF_HOST, 0);
    }
}
