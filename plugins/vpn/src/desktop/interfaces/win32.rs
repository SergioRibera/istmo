//! Values of the `IP_ADAPTER_ADDRESSES_LH` fields `GetAdaptersAddresses`
//! fills in, mapped without Windows types so the mapping is checked on
//! every host (`<ipifcons.h>`, `<ifdef.h>`, `<nldef.h>`, `<ws2def.h>`).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::{AddrFlags, LinkFlags};

const IF_TYPE_PPP: u32 = 23;
const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const IF_TYPE_IEEE80211: u32 = 71;
const IF_TYPE_TUNNEL: u32 = 131;
const IF_OPER_STATUS_UP: i32 = 1;

const AF_INET: u16 = 2;
const AF_INET6: u16 = 23;

/// `NL_DAD_STATE` values.
const DAD_TENTATIVE: i32 = 1;
const DAD_DUPLICATE: i32 = 2;
const DAD_DEPRECATED: i32 = 3;
/// `IpPrefixOriginRouterAdvertisement`, `IpSuffixOriginRandom`.
const PREFIX_ORIGIN_ROUTER_ADVERTISEMENT: i32 = 4;
const SUFFIX_ORIGIN_RANDOM: i32 = 5;

#[cfg(target_os = "windows")]
const _: () = {
    use windows_sys::Win32::NetworkManagement::IpHelper as ip;
    use windows_sys::Win32::NetworkManagement::Ndis as ndis;
    use windows_sys::Win32::Networking::WinSock as ws;
    assert!(IF_TYPE_PPP == ip::IF_TYPE_PPP);
    assert!(IF_TYPE_SOFTWARE_LOOPBACK == ip::IF_TYPE_SOFTWARE_LOOPBACK);
    assert!(IF_TYPE_IEEE80211 == ip::IF_TYPE_IEEE80211);
    assert!(IF_TYPE_TUNNEL == ip::IF_TYPE_TUNNEL);
    assert!(IF_OPER_STATUS_UP == ndis::IfOperStatusUp);
    assert!(AF_INET == ws::AF_INET);
    assert!(AF_INET6 == ws::AF_INET6);
    assert!(DAD_TENTATIVE == ws::IpDadStateTentative);
    assert!(DAD_DUPLICATE == ws::IpDadStateDuplicate);
    assert!(DAD_DEPRECATED == ws::IpDadStateDeprecated);
    assert!(PREFIX_ORIGIN_ROUTER_ADVERTISEMENT == ws::IpPrefixOriginRouterAdvertisement);
    assert!(SUFFIX_ORIGIN_RANDOM == ws::IpSuffixOriginRandom);
};

/// The interface state from its `IfType` and `OperStatus`. Windows has no
/// separate administrative state here: an adapter that is not
/// operationally up is neither up nor running.
pub(super) const fn link_flags(if_type: u32, oper_status: i32) -> LinkFlags {
    let up = oper_status == IF_OPER_STATUS_UP;
    LinkFlags::NONE
        .with_if(LinkFlags::UP, up)
        .with_if(LinkFlags::RUNNING, up)
        .with_if(LinkFlags::LOOPBACK, if_type == IF_TYPE_SOFTWARE_LOOPBACK)
        .with_if(
            LinkFlags::POINT_TO_POINT,
            matches!(if_type, IF_TYPE_PPP | IF_TYPE_TUNNEL),
        )
        .with_if(LinkFlags::WIRELESS, if_type == IF_TYPE_IEEE80211)
}

/// The fields of one `IP_ADAPTER_UNICAST_ADDRESS_LH` that set its flags.
#[derive(Debug, Clone, Copy)]
pub(super) struct UnicastState {
    pub(super) prefix_origin: i32,
    pub(super) suffix_origin: i32,
    pub(super) dad_state: i32,
    pub(super) preferred_lifetime: u32,
}

impl UnicastState {
    /// Temporary: an IPv6 address from a router advertisement with a
    /// random interface identifier. Deprecated: the DAD state says so or
    /// the preferred lifetime ran out.
    pub(super) const fn flags(self, ipv6: bool) -> AddrFlags {
        AddrFlags::NONE
            .with_if(
                AddrFlags::TEMPORARY,
                ipv6 && self.prefix_origin == PREFIX_ORIGIN_ROUTER_ADVERTISEMENT
                    && self.suffix_origin == SUFFIX_ORIGIN_RANDOM,
            )
            .with_if(
                AddrFlags::DEPRECATED,
                self.dad_state == DAD_DEPRECATED || self.preferred_lifetime == 0,
            )
            .with_if(AddrFlags::TENTATIVE, self.dad_state == DAD_TENTATIVE)
            .with_if(AddrFlags::DUPLICATE, self.dad_state == DAD_DUPLICATE)
    }
}

/// The address of a `SOCKADDR_IN` / `SOCKADDR_IN6` given as its bytes
/// (`iSockaddrLength` of them).
pub(super) fn sockaddr_ip(sockaddr: &[u8]) -> Option<IpAddr> {
    let family = u16::from_ne_bytes(sockaddr.get(0..2)?.try_into().ok()?);
    match family {
        AF_INET => {
            let octets: [u8; 4] = sockaddr.get(4..8)?.try_into().ok()?;
            Some(IpAddr::V4(Ipv4Addr::from(octets)))
        }
        AF_INET6 => {
            let octets: [u8; 16] = sockaddr.get(8..24)?.try_into().ok()?;
            Some(IpAddr::V6(Ipv6Addr::from(octets)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_interface_types_and_status() {
        let wifi = link_flags(IF_TYPE_IEEE80211, IF_OPER_STATUS_UP);
        assert!(wifi.contains(LinkFlags::UP));
        assert!(wifi.contains(LinkFlags::RUNNING));
        assert!(wifi.contains(LinkFlags::WIRELESS));
        assert!(!wifi.contains(LinkFlags::POINT_TO_POINT));
        // IfOperStatusDown.
        let down = link_flags(6, 2);
        assert!(!down.contains(LinkFlags::UP));
        assert!(!down.contains(LinkFlags::RUNNING));
        assert!(link_flags(IF_TYPE_SOFTWARE_LOOPBACK, 1).contains(LinkFlags::LOOPBACK));
        assert!(link_flags(IF_TYPE_PPP, 1).contains(LinkFlags::POINT_TO_POINT));
        assert!(link_flags(IF_TYPE_TUNNEL, 1).contains(LinkFlags::POINT_TO_POINT));
    }

    #[test]
    fn maps_address_states() {
        let preferred = UnicastState {
            prefix_origin: PREFIX_ORIGIN_ROUTER_ADVERTISEMENT,
            suffix_origin: SUFFIX_ORIGIN_RANDOM,
            dad_state: 4,
            preferred_lifetime: 3600,
        };
        let flags = preferred.flags(true);
        assert!(flags.contains(AddrFlags::TEMPORARY));
        assert!(!flags.contains(AddrFlags::DEPRECATED));
        assert!(!preferred.flags(false).contains(AddrFlags::TEMPORARY));
        // A link-layer suffix (IpSuffixOriginLinkLayerAddress) is stable.
        let stable = UnicastState {
            suffix_origin: 4,
            ..preferred
        };
        assert!(!stable.flags(true).contains(AddrFlags::TEMPORARY));
        let expired = UnicastState {
            preferred_lifetime: 0,
            ..preferred
        };
        assert!(expired.flags(true).contains(AddrFlags::DEPRECATED));
        let deprecated = UnicastState {
            dad_state: DAD_DEPRECATED,
            ..preferred
        };
        assert!(deprecated.flags(true).contains(AddrFlags::DEPRECATED));
        let tentative = UnicastState {
            dad_state: DAD_TENTATIVE,
            ..preferred
        };
        assert!(tentative.flags(true).contains(AddrFlags::TENTATIVE));
        let duplicate = UnicastState {
            dad_state: DAD_DUPLICATE,
            ..preferred
        };
        assert!(duplicate.flags(true).contains(AddrFlags::DUPLICATE));
    }

    #[test]
    fn reads_socket_addresses() {
        let mut v4 = vec![0u8; 16];
        v4[0..2].copy_from_slice(&AF_INET.to_ne_bytes());
        v4[4..8].copy_from_slice(&[192, 168, 1, 20]);
        assert_eq!(sockaddr_ip(&v4), Some("192.168.1.20".parse().unwrap()));
        let mut v6 = vec![0u8; 28];
        v6[0..2].copy_from_slice(&AF_INET6.to_ne_bytes());
        let ip: Ipv6Addr = "fe80::1".parse().unwrap();
        v6[8..24].copy_from_slice(&ip.octets());
        v6[24..28].copy_from_slice(&12u32.to_ne_bytes());
        assert_eq!(sockaddr_ip(&v6), Some(IpAddr::V6(ip)));
        assert_eq!(sockaddr_ip(&v6[..20]), None);
        assert_eq!(sockaddr_ip(&[0, 0, 0, 0]), None);
        assert_eq!(sockaddr_ip(&[]), None);
    }
}
