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
pub(crate) const RTM_GET: u8 = 4;
const RTF_UP: i32 = 0x1;
const RTF_GATEWAY: i32 = 0x2;
const RTF_HOST: i32 = 0x4;
const RTF_STATIC: i32 = 0x800;
/// Flags of routes the kernel made for one neighbor or bound to one
/// interface's sockets, which take no other traffic: `RTF_HOST`,
/// `RTF_LLINFO`, `RTF_WASCLONED`, `RTF_IFSCOPE`.
const RTF_NOT_SHARED: i32 = RTF_HOST | 0x400 | 0x2_0000 | 0x100_0000;
const RTA_DST: i32 = 0x1;
const RTA_GATEWAY: i32 = 0x2;
const RTA_NETMASK: i32 = 0x4;
const RTA_IFP: i32 = 0x10;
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

fn sockaddr_ip(ip: IpAddr) -> Vec<u8> {
    match ip {
        IpAddr::V4(v4) => sockaddr_in(v4).to_vec(),
        IpAddr::V6(v6) => sockaddr_in6(v6).to_vec(),
    }
}

fn header(
    kind: u8,
    seq: i32,
    pid: i32,
    index: u16,
    flags: i32,
    addrs: i32,
    body: &[u8],
) -> Vec<u8> {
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
    out.extend_from_slice(body);
    out
}

/// A routing socket message adding or deleting `route`: through
/// `gateway` when given, otherwise with interface `index`'s link address
/// as gateway; the netmask is left out for host routes.
pub(crate) fn route_message(
    kind: u8,
    seq: i32,
    pid: i32,
    index: u16,
    route: IpPrefix,
    gateway: Option<IpAddr>,
) -> Vec<u8> {
    let host = match route.addr() {
        IpAddr::V4(_) => route.prefix_len() == 32,
        IpAddr::V6(_) => route.prefix_len() == 128,
    };
    let mut addrs = RTA_DST | RTA_GATEWAY;
    let mut flags = RTF_UP | RTF_STATIC;
    let mut body = sockaddr_ip(route.network());
    match gateway {
        Some(gateway) => {
            body.extend_from_slice(&sockaddr_ip(gateway));
            flags |= RTF_GATEWAY;
        }
        None => body.extend_from_slice(&sockaddr_dl(index)),
    }
    if host {
        flags |= RTF_HOST;
    } else {
        addrs |= RTA_NETMASK;
        body.extend_from_slice(&match route.addr() {
            IpAddr::V4(_) => sockaddr_in(mask_v4(route.prefix_len())).to_vec(),
            IpAddr::V6(_) => sockaddr_in6(mask_v6(route.prefix_len())).to_vec(),
        });
    }
    header(kind, seq, pid, index, flags, addrs, &body)
}

/// An `RTM_GET` for the exact default route of one family, asking for
/// its interface (`RTA_IFP`).
pub(crate) fn default_route_query(seq: i32, pid: i32, ipv6: bool) -> Vec<u8> {
    let (any, mask) = if ipv6 {
        (
            sockaddr_in6(Ipv6Addr::UNSPECIFIED).to_vec(),
            sockaddr_in6(Ipv6Addr::UNSPECIFIED).to_vec(),
        )
    } else {
        (
            sockaddr_in(Ipv4Addr::UNSPECIFIED).to_vec(),
            sockaddr_in(Ipv4Addr::UNSPECIFIED).to_vec(),
        )
    };
    let mut body = any;
    body.extend_from_slice(&mask);
    body.extend_from_slice(&sockaddr_dl(0));
    header(
        RTM_GET,
        seq,
        pid,
        0,
        RTF_UP,
        RTA_DST | RTA_NETMASK | RTA_IFP,
        &body,
    )
}

/// A routing socket message as far as default-route lookups need it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RouteReply {
    pub(crate) kind: u8,
    pub(crate) index: u16,
    pub(crate) pid: i32,
    pub(crate) seq: i32,
    pub(crate) errno: i32,
    /// The gateway address; `None` for a link-level gateway.
    pub(crate) gateway: Option<IpAddr>,
}

/// Darwin's `ROUNDUP`: socket addresses are padded to 4 bytes.
const fn roundup(len: usize) -> usize {
    if len == 0 { 4 } else { 1 + ((len - 1) | 3) }
}

fn i32_at(bytes: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_ne_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// Parses a routing socket message.
pub(crate) fn parse_reply(bytes: &[u8]) -> Option<RouteReply> {
    let header = bytes.get(..RT_MSGHDR)?;
    let kind = header[3];
    let index = u16::from_ne_bytes([header[4], header[5]]);
    let addrs = i32_at(header, 12)?;
    let pid = i32_at(header, 16)?;
    let seq = i32_at(header, 20)?;
    let errno = i32_at(header, 24)?;
    let mut offset = RT_MSGHDR;
    let mut gateway = None;
    for bit in 0..8 {
        if addrs & (1 << bit) == 0 {
            continue;
        }
        let len = usize::from(*bytes.get(offset)?);
        if bit == 1 {
            let family = *bytes.get(offset + 1)?;
            gateway = match family {
                AF_INET => {
                    let octets: [u8; 4] = bytes.get(offset + 4..offset + 8)?.try_into().ok()?;
                    Some(IpAddr::V4(Ipv4Addr::from(octets)))
                }
                AF_INET6 => {
                    let octets: [u8; 16] = bytes.get(offset + 8..offset + 24)?.try_into().ok()?;
                    Some(IpAddr::V6(Ipv6Addr::from(octets)))
                }
                _ => None,
            };
        }
        offset += roundup(len);
    }
    Some(RouteReply {
        kind,
        index,
        pid,
        seq,
        errno,
        gateway,
    })
}

/// The interface index and destination of each network route in a
/// `NET_RT_DUMP`; damaged messages end it.
pub(crate) fn parse_dump(mut bytes: &[u8]) -> impl Iterator<Item = (u16, IpPrefix)> {
    std::iter::from_fn(move || {
        let len = usize::from(u16::from_ne_bytes([*bytes.first()?, *bytes.get(1)?]));
        if len < RT_MSGHDR {
            return None;
        }
        let (message, rest) = bytes.split_at_checked(len)?;
        bytes = rest;
        Some(network_route(message))
    })
    .flatten()
}

/// The interface index and destination of one routing message, `None` for
/// a single address or a route that only some sockets use.
fn network_route(message: &[u8]) -> Option<(u16, IpPrefix)> {
    let index = u16::from_ne_bytes([message[4], message[5]]);
    let addrs = i32_at(message, 12)?;
    if i32_at(message, 8)? & RTF_NOT_SHARED != 0 || addrs & RTA_DST == 0 {
        return None;
    }
    let destination = message.get(RT_MSGHDR..)?;
    let mut offset = 0;
    let mut mask: &[u8] = &[];
    for bit in 0..3 {
        if addrs & (1 << bit) == 0 {
            continue;
        }
        let sockaddr = destination.get(offset..)?;
        let len = usize::from(*sockaddr.first()?);
        if 1 << bit == RTA_NETMASK {
            mask = sockaddr.get(..len)?;
        }
        offset += roundup(len);
    }
    // The kernel cuts a netmask after its last byte that is not zero.
    let ones = |from: usize| -> u8 {
        let bits: u32 = mask.iter().skip(from).map(|byte| byte.count_ones()).sum();
        u8::try_from(bits).unwrap_or(u8::MAX)
    };
    let (addr, len) = match *destination.get(1)? {
        AF_INET => {
            let octets: [u8; 4] = destination.get(4..8)?.try_into().ok()?;
            (IpAddr::V4(octets.into()), ones(4))
        }
        AF_INET6 => {
            let octets: [u8; 16] = destination.get(8..24)?.try_into().ok()?;
            (IpAddr::V6(octets.into()), ones(8))
        }
        _ => return None,
    };
    let route = IpPrefix::new(addr, len).ok()?;
    Some((index, route.truncated()))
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
    fn dumps_list_network_routes() {
        let route =
            |index, text: &str| route_message(RTM_GET, 1, 2, index, text.parse().unwrap(), None);
        let mut dump = route(4, "203.0.113.0/24");
        // As the kernel writes it: the mask cut after its last byte.
        let mut cut = route(5, "10.0.0.0/8");
        let mask = cut.len() - SOCKADDR_IN;
        cut.truncate(mask + 8);
        cut[mask] = 5;
        let len = u16::try_from(cut.len()).unwrap();
        cut[..2].copy_from_slice(&len.to_ne_bytes());
        dump.extend(cut);
        dump.extend(route(4, "203.0.113.9/32"));
        dump.extend(route(6, "2001:db8::/64"));
        let routes: Vec<_> = parse_dump(&dump)
            .map(|(index, route)| (index, route.to_string()))
            .collect();
        assert_eq!(
            routes,
            [
                (4, "203.0.113.0/24".to_owned()),
                (5, "10.0.0.0/8".to_owned()),
                (6, "2001:db8::/64".to_owned()),
            ]
        );
        assert_eq!(parse_dump(&dump[..RT_MSGHDR]).count(), 0);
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
        let net = route_message(RTM_ADD, 7, 42, 9, "100.64.0.0/10".parse().unwrap(), None);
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

        let host = route_message(RTM_DELETE, 8, 42, 9, "fd00::1/128".parse().unwrap(), None);
        assert_eq!(host.len(), RT_MSGHDR + 28 + 20);
        let flags = i32::from_ne_bytes(host[8..12].try_into().unwrap());
        assert_ne!(flags & RTF_HOST, 0);

        let via = route_message(
            RTM_ADD,
            9,
            42,
            4,
            "198.51.100.7/32".parse().unwrap(),
            Some("192.0.2.1".parse().unwrap()),
        );
        assert_eq!(via.len(), RT_MSGHDR + 16 + 16);
        let flags = i32::from_ne_bytes(via[8..12].try_into().unwrap());
        assert_ne!(flags & RTF_GATEWAY, 0);
        let parsed = parse_reply(&via).unwrap();
        assert_eq!(parsed.gateway, Some("192.0.2.1".parse().unwrap()));
        assert_eq!(
            (parsed.kind, parsed.index, parsed.pid, parsed.seq),
            (RTM_ADD, 4, 42, 9)
        );
    }

    #[test]
    fn queries_and_parses_the_default_route() {
        let query = default_route_query(3, 77, false);
        assert_eq!(query.len(), RT_MSGHDR + 16 + 16 + 20);
        assert_eq!(query[3], RTM_GET);
        // A reply with a link-level gateway (point-to-point default).
        let body = [
            sockaddr_in(Ipv4Addr::UNSPECIFIED).to_vec(),
            sockaddr_dl(5).to_vec(),
        ]
        .concat();
        let reply = header(RTM_GET, 3, 77, 5, 0, RTA_DST | RTA_GATEWAY, &body);
        let parsed = parse_reply(&reply).unwrap();
        assert_eq!(parsed.gateway, None);
        assert_eq!(parsed.index, 5);
        assert_eq!(roundup(0), 4);
        assert_eq!(roundup(20), 20);
        assert_eq!(roundup(17), 20);
        assert_eq!(roundup(28), 28);
    }
}
