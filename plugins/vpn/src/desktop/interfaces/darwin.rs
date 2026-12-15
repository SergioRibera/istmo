//! Byte layouts and values of what `getifaddrs` returns on macOS and of
//! the interface `ioctl`s asked about each address and interface, read
//! from plain bytes so they are checked on every host (`<net/if.h>`,
//! `<net/if_media.h>`, `<netinet6/in6_var.h>` on 64-bit macOS).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::{AddrFlags, LinkFlags};
use crate::desktop::link::darwin_msg;

pub(super) const AF_INET: u8 = darwin_msg::AF_INET;
pub(super) const AF_LINK: u8 = darwin_msg::AF_LINK;
pub(super) const AF_INET6: u8 = darwin_msg::AF_INET6;

const IFF_UP: u32 = 0x1;
const IFF_LOOPBACK: u32 = 0x8;
const IFF_POINTOPOINT: u32 = 0x10;
const IFF_RUNNING: u32 = 0x40;

/// `_IOWR('i', 73, struct in6_ifreq)` (288 bytes).
pub(super) const SIOCGIFAFLAG_IN6: u64 = 0xc120_6949;
/// `IN6_IFF_*` of `ifru_flags6`.
const IN6_IFF_TENTATIVE: u32 = 0x0002;
const IN6_IFF_DUPLICATED: u32 = 0x0004;
const IN6_IFF_DEPRECATED: u32 = 0x0010;
const IN6_IFF_TEMPORARY: u32 = 0x0080;

/// `_IOWR('i', 56, struct ifmediareq)`; the structure is 44 bytes under
/// `#pragma pack(4)`.
pub(super) const SIOCGIFMEDIA: u64 = 0xc02c_6938;
pub(super) const IFMEDIAREQ: usize = 44;
/// `IFM_NMASK` (network type bits of a media word) and `IFM_IEEE80211`.
const IFM_NMASK: u32 = 0xe0;
const IFM_IEEE80211: u32 = 0x80;

const IFNAMSIZ: usize = 16;

/// The interface flags `ifa_flags` carries.
pub(super) const fn link_flags(ifa_flags: u32) -> LinkFlags {
    LinkFlags::NONE
        .with_if(LinkFlags::UP, ifa_flags & IFF_UP != 0)
        .with_if(LinkFlags::RUNNING, ifa_flags & IFF_RUNNING != 0)
        .with_if(LinkFlags::LOOPBACK, ifa_flags & IFF_LOOPBACK != 0)
        .with_if(LinkFlags::POINT_TO_POINT, ifa_flags & IFF_POINTOPOINT != 0)
}

/// The family of a socket address (`sa_family`), `None` when too short.
pub(super) fn family(sockaddr: &[u8]) -> Option<u8> {
    sockaddr.get(1).copied()
}

/// The address and IPv6 scope id of a `sockaddr_in` / `sockaddr_in6`.
///
/// The kernel embeds the scope of a link-local IPv6 address in its
/// second 16-bit word (the KAME convention) and `getifaddrs` passes it
/// through: the word is cleared and becomes the scope id when the
/// address carries none.
pub(super) fn sockaddr_ip(sockaddr: &[u8]) -> Option<(IpAddr, u32)> {
    match family(sockaddr)? {
        AF_INET => {
            let octets: [u8; 4] = sockaddr.get(4..8)?.try_into().ok()?;
            Some((IpAddr::V4(Ipv4Addr::from(octets)), 0))
        }
        AF_INET6 => {
            let mut octets: [u8; 16] = sockaddr.get(8..24)?.try_into().ok()?;
            let mut scope = sockaddr
                .get(24..28)
                .and_then(|bytes| bytes.try_into().ok())
                .map_or(0, u32::from_ne_bytes);
            let embeds_scope = (octets[0] == 0xfe && octets[1] & 0xc0 == 0x80)
                || (octets[0] == 0xff && matches!(octets[1] & 0x0f, 0x01 | 0x02));
            if embeds_scope {
                let embedded = u16::from_be_bytes([octets[2], octets[3]]);
                if scope == 0 {
                    scope = u32::from(embedded);
                }
                octets[2] = 0;
                octets[3] = 0;
            }
            Some((IpAddr::V6(Ipv6Addr::from(octets)), scope))
        }
        _ => None,
    }
}

/// The prefix length of a netmask socket address for an address of
/// family `v6` or IPv4. The routing code shortens netmasks to their last
/// non-zero byte (`sa_len` says how many bytes are there, and the family
/// may be left out), so missing bytes are zeros. The leading ones count.
pub(super) fn netmask_len(sockaddr: &[u8], v6: bool) -> u8 {
    let (start, width) = if v6 { (8, 16) } else { (4, 4) };
    let end = sockaddr.len().min(start + width);
    let mask = sockaddr.get(start..end).unwrap_or_default();
    let mut len = 0u8;
    for byte in mask {
        // At most 8 per byte, 128 in all: fits in a u8.
        let ones = u8::try_from(byte.leading_ones()).unwrap_or(8);
        len += ones;
        if ones < 8 {
            break;
        }
    }
    len
}

/// The interface index of a `sockaddr_dl` (`sdl_index`).
pub(super) fn link_index(sockaddr: &[u8]) -> Option<u16> {
    if family(sockaddr)? != AF_LINK {
        return None;
    }
    let bytes: [u8; 2] = sockaddr.get(2..4)?.try_into().ok()?;
    Some(u16::from_ne_bytes(bytes))
}

/// `struct in6_ifreq` asking `SIOCGIFAFLAG_IN6` about `addr` on `name`.
/// The kernel fills in the scope of a link-local address itself.
pub(super) fn in6_flags_request(name: &str, addr: Ipv6Addr) -> [u8; darwin_msg::IN6_IFREQ] {
    darwin_msg::in6_ifreq(name, addr)
}

/// The address flags in a `SIOCGIFAFLAG_IN6` reply (`ifru_flags6`).
pub(super) fn in6_flags(reply: &[u8; darwin_msg::IN6_IFREQ]) -> AddrFlags {
    let mut word = [0u8; 4];
    word.copy_from_slice(&reply[IFNAMSIZ..IFNAMSIZ + 4]);
    let flags = u32::from_ne_bytes(word);
    AddrFlags::NONE
        .with_if(AddrFlags::TEMPORARY, flags & IN6_IFF_TEMPORARY != 0)
        .with_if(AddrFlags::DEPRECATED, flags & IN6_IFF_DEPRECATED != 0)
        .with_if(AddrFlags::TENTATIVE, flags & IN6_IFF_TENTATIVE != 0)
        .with_if(AddrFlags::DUPLICATE, flags & IN6_IFF_DUPLICATED != 0)
}

/// `struct ifmediareq` asking `SIOCGIFMEDIA` about `name`, without the
/// list of supported media (`ifm_count` 0, `ifm_ulist` null).
pub(super) fn ifmediareq(name: &str) -> [u8; IFMEDIAREQ] {
    let mut out = [0u8; IFMEDIAREQ];
    let bytes = name.as_bytes();
    let len = bytes.len().min(IFNAMSIZ - 1);
    out[..len].copy_from_slice(&bytes[..len]);
    out
}

/// Whether a `SIOCGIFMEDIA` reply describes IEEE 802.11 media (the
/// current or the active media word).
pub(super) fn media_is_wireless(reply: &[u8; IFMEDIAREQ]) -> bool {
    // ifm_current at 16, ifm_mask 20, ifm_status 24, ifm_active 28.
    [16, 28].into_iter().any(|offset| {
        let mut word = [0u8; 4];
        word.copy_from_slice(&reply[offset..offset + 4]);
        u32::from_ne_bytes(word) & IFM_NMASK == IFM_IEEE80211
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sockaddr_in(ip: [u8; 4]) -> Vec<u8> {
        let mut out = vec![16, AF_INET, 0, 0];
        out.extend_from_slice(&ip);
        out.extend_from_slice(&[0; 8]);
        out
    }

    fn sockaddr_in6(ip: Ipv6Addr, scope: u32) -> Vec<u8> {
        let mut out = vec![28, AF_INET6, 0, 0, 0, 0, 0, 0];
        out.extend_from_slice(&ip.octets());
        out.extend_from_slice(&scope.to_ne_bytes());
        out
    }

    #[test]
    fn reads_addresses_and_kame_scopes() {
        assert_eq!(
            sockaddr_ip(&sockaddr_in([192, 168, 1, 20])),
            Some(("192.168.1.20".parse().unwrap(), 0))
        );
        let global: Ipv6Addr = "2001:db8::7".parse().unwrap();
        assert_eq!(
            sockaddr_ip(&sockaddr_in6(global, 0)),
            Some((IpAddr::V6(global), 0))
        );
        // fe80:4::1 is fe80::1 on interface 4.
        let embedded: Ipv6Addr = "fe80:4::1".parse().unwrap();
        assert_eq!(
            sockaddr_ip(&sockaddr_in6(embedded, 0)),
            Some(("fe80::1".parse().unwrap(), 4))
        );
        assert_eq!(
            sockaddr_ip(&sockaddr_in6(embedded, 9)),
            Some(("fe80::1".parse().unwrap(), 9))
        );
        assert_eq!(sockaddr_ip(&[16, AF_LINK, 0, 0]), None);
        assert_eq!(sockaddr_ip(&[16, AF_INET, 0]), None);
        assert_eq!(sockaddr_ip(&[]), None);
    }

    #[test]
    fn reads_shortened_netmasks() {
        assert_eq!(netmask_len(&sockaddr_in([255, 255, 255, 0]), false), 24);
        assert_eq!(netmask_len(&sockaddr_in([255, 255, 255, 255]), false), 32);
        assert_eq!(netmask_len(&sockaddr_in([255, 192, 0, 0]), false), 10);
        // Shortened to its last non-zero byte, family left out.
        assert_eq!(netmask_len(&[7, 0, 0, 0, 255, 255, 255], false), 24);
        assert_eq!(netmask_len(&[0], false), 0);
        let v6 = sockaddr_in6("ffff:ffff:ffff:ffff::".parse().unwrap(), 0);
        assert_eq!(netmask_len(&v6, true), 64);
        assert_eq!(netmask_len(&v6[..16], true), 64);
        let all = sockaddr_in6(Ipv6Addr::from(u128::MAX), 0);
        assert_eq!(netmask_len(&all, true), 128);
    }

    #[test]
    fn reads_link_addresses_and_flags() {
        let mut dl = vec![20, AF_LINK];
        dl.extend_from_slice(&7u16.to_ne_bytes());
        dl.extend_from_slice(&[0; 16]);
        assert_eq!(link_index(&dl), Some(7));
        assert_eq!(link_index(&sockaddr_in([1, 2, 3, 4])), None);

        let flags = link_flags(0x1 | 0x40 | 0x10 | 0x8000);
        assert!(flags.contains(LinkFlags::UP));
        assert!(flags.contains(LinkFlags::RUNNING));
        assert!(flags.contains(LinkFlags::POINT_TO_POINT));
        assert!(!flags.contains(LinkFlags::LOOPBACK));
        assert!(link_flags(0x8).contains(LinkFlags::LOOPBACK));
    }

    #[test]
    fn builds_and_reads_the_address_flag_request() {
        let request = in6_flags_request("en0", "fe80::1".parse().unwrap());
        assert_eq!(&request[..4], b"en0\0");
        assert_eq!(request[17], AF_INET6);
        let mut reply = request;
        reply[16..20].copy_from_slice(&(IN6_IFF_TEMPORARY | IN6_IFF_DEPRECATED).to_ne_bytes());
        let flags = in6_flags(&reply);
        assert!(flags.contains(AddrFlags::TEMPORARY));
        assert!(flags.contains(AddrFlags::DEPRECATED));
        assert!(!flags.contains(AddrFlags::TENTATIVE));
        reply[16..20].copy_from_slice(&(IN6_IFF_TENTATIVE | IN6_IFF_DUPLICATED).to_ne_bytes());
        let flags = in6_flags(&reply);
        assert!(flags.contains(AddrFlags::TENTATIVE));
        assert!(flags.contains(AddrFlags::DUPLICATE));
        // The size in the request code is the structure's.
        assert_eq!(
            (SIOCGIFAFLAG_IN6 >> 16) & 0x1fff,
            darwin_msg::IN6_IFREQ as u64
        );
        assert_eq!((SIOCGIFMEDIA >> 16) & 0x1fff, IFMEDIAREQ as u64);
    }

    #[test]
    fn reads_media_words() {
        let mut reply = ifmediareq("en0");
        assert_eq!(&reply[..4], b"en0\0");
        assert!(!media_is_wireless(&reply));
        // IFM_ETHER | IFM_AUTO.
        reply[16..20].copy_from_slice(&0x20u32.to_ne_bytes());
        assert!(!media_is_wireless(&reply));
        // IFM_IEEE80211 | IFM_AUTO as the active word.
        reply[28..32].copy_from_slice(&0x80u32.to_ne_bytes());
        assert!(media_is_wireless(&reply));
        assert_eq!(&ifmediareq("a-very-long-interface-name")[15..17], &[0, 0]);
    }
}
