//! Linux: one rtnetlink dump of the links and one of the addresses (both
//! families). Wireless devices are the ones sysfs gives a `phy80211` link
//! (cfg80211) or a `wireless` directory (wireless extensions).

use std::net::IpAddr;
use std::path::Path;

use netlink_packet_route::AddressFamily;
use netlink_packet_route::address::{AddressAttribute, AddressFlags, AddressMessage};
use netlink_packet_route::link::{LinkAttribute, LinkFlags as KernelLinkFlags, LinkMessage};

use super::{AddrFlags, InterfaceAddress, InterfacesError, LinkFlags, NetworkInterface};
use crate::desktop::link::Rtnetlink;
use crate::desktop::{Interface, IpPrefix};

pub(super) fn list() -> Result<Vec<NetworkInterface>, InterfacesError> {
    let mut backend =
        Rtnetlink::open().map_err(|source| InterfacesError::os("open rtnetlink", source))?;
    let links = backend
        .links()
        .map_err(|source| InterfacesError::os("dump the links", source))?;
    let addresses = backend
        .addresses()
        .map_err(|source| InterfacesError::os("dump the addresses", source))?;
    let addresses: Vec<(u32, InterfaceAddress)> =
        addresses.iter().filter_map(address_from).collect();
    Ok(links
        .iter()
        .filter_map(|link| {
            let (interface, flags, mtu) = link_from(link)?;
            let flags = flags.with_if(LinkFlags::WIRELESS, is_wireless(interface.name()));
            let own = addresses
                .iter()
                .filter(|(index, _)| *index == interface.index())
                .map(|(_, address)| *address)
                .collect();
            Some(NetworkInterface::new(interface, flags, mtu, own))
        })
        .collect())
}

/// The interface, its flags (without wireless) and its MTU; `None` for a
/// link without a name.
fn link_from(link: &LinkMessage) -> Option<(Interface, LinkFlags, u32)> {
    let mut name = None;
    let mut mtu = 0;
    for attribute in &link.attributes {
        match attribute {
            LinkAttribute::IfName(value) => name = Some(value.clone()),
            LinkAttribute::Mtu(value) => mtu = *value,
            _ => {}
        }
    }
    let kernel = link.header.flags;
    let flags = LinkFlags::NONE
        .with_if(LinkFlags::UP, kernel.contains(KernelLinkFlags::Up))
        .with_if(
            LinkFlags::RUNNING,
            kernel.contains(KernelLinkFlags::Running),
        )
        .with_if(
            LinkFlags::LOOPBACK,
            kernel.contains(KernelLinkFlags::Loopback),
        )
        .with_if(
            LinkFlags::POINT_TO_POINT,
            kernel.contains(KernelLinkFlags::Pointopoint),
        );
    Some((
        Interface {
            name: name?,
            index: link.header.index,
        },
        flags,
        mtu,
    ))
}

/// The interface index and the address. The local address wins over the
/// peer one (`IFA_LOCAL` over `IFA_ADDRESS`, as `ip address` shows it),
/// and the 32-bit `IFA_FLAGS` over the header's 8 bits. IPv6 temporary
/// addresses carry `IFA_F_TEMPORARY`, the bit IPv4 calls "secondary".
fn address_from(message: &AddressMessage) -> Option<(u32, InterfaceAddress)> {
    let mut local = None;
    let mut address = None;
    let mut flags = AddressFlags::from_bits_retain(u32::from(message.header.flags.bits()));
    for attribute in &message.attributes {
        match attribute {
            AddressAttribute::Local(ip) => local = Some(*ip),
            AddressAttribute::Address(ip) => address = Some(*ip),
            AddressAttribute::Flags(all) => flags = *all,
            _ => {}
        }
    }
    let ip: IpAddr = local.or(address)?;
    let family_matches = matches!(
        (message.header.family, ip),
        (AddressFamily::Inet, IpAddr::V4(_)) | (AddressFamily::Inet6, IpAddr::V6(_))
    );
    if !family_matches {
        return None;
    }
    let prefix = IpPrefix::new(ip, message.header.prefix_len).ok()?;
    let flags = AddrFlags::NONE
        .with_if(
            AddrFlags::TEMPORARY,
            ip.is_ipv6() && flags.contains(AddressFlags::Secondary),
        )
        .with_if(
            AddrFlags::DEPRECATED,
            flags.contains(AddressFlags::Deprecated),
        )
        .with_if(
            AddrFlags::TENTATIVE,
            flags.contains(AddressFlags::Tentative) && !flags.contains(AddressFlags::Dadfailed),
        )
        .with_if(
            AddrFlags::DUPLICATE,
            flags.contains(AddressFlags::Dadfailed),
        );
    Some((message.header.index, InterfaceAddress::new(prefix, flags)))
}

fn is_wireless(name: &str) -> bool {
    is_wireless_in(Path::new("/sys/class/net"), name)
}

fn is_wireless_in(root: &Path, name: &str) -> bool {
    // A name with a separator would leave `/sys/class/net`; the kernel
    // never gives one.
    if name.is_empty() || name.contains('/') || name.starts_with('.') {
        return false;
    }
    let device = root.join(name);
    device.join("phy80211").exists() || device.join("wireless").exists()
}

#[cfg(test)]
mod tests {
    use netlink_packet_route::address::AddressHeaderFlags;

    use super::*;

    fn address(family: AddressFamily, attributes: Vec<AddressAttribute>) -> AddressMessage {
        let mut message = AddressMessage::default();
        message.header.family = family;
        message.header.prefix_len = 64;
        message.header.index = 3;
        message.attributes = attributes;
        message
    }

    #[test]
    fn reads_link_messages() {
        let mut link = LinkMessage::default();
        link.header.index = 4;
        link.header.flags = KernelLinkFlags::Up
            | KernelLinkFlags::Running
            | KernelLinkFlags::Pointopoint
            | KernelLinkFlags::LowerUp;
        link.attributes = vec![
            LinkAttribute::IfName("tun0".to_owned()),
            LinkAttribute::Mtu(1280),
        ];
        let (interface, flags, mtu) = link_from(&link).unwrap();
        assert_eq!(
            (interface.name(), interface.index(), mtu),
            ("tun0", 4, 1280)
        );
        assert!(flags.contains(LinkFlags::UP));
        assert!(flags.contains(LinkFlags::RUNNING));
        assert!(flags.contains(LinkFlags::POINT_TO_POINT));
        assert!(!flags.contains(LinkFlags::LOOPBACK));

        link.attributes.clear();
        assert!(link_from(&link).is_none());
    }

    #[test]
    fn reads_address_messages() {
        let v6: IpAddr = "2001:db8::7".parse().unwrap();
        let (index, temporary) = address_from(&address(
            AddressFamily::Inet6,
            vec![
                AddressAttribute::Address(v6),
                AddressAttribute::Flags(AddressFlags::Secondary | AddressFlags::Deprecated),
            ],
        ))
        .unwrap();
        assert_eq!(index, 3);
        assert_eq!(temporary.prefix().to_string(), "2001:db8::7/64");
        assert!(temporary.is_temporary());
        assert!(temporary.is_deprecated());
        assert!(!temporary.is_tentative());

        // IFA_FLAGS absent: the header's byte counts.
        let mut tentative = address(AddressFamily::Inet6, vec![AddressAttribute::Address(v6)]);
        tentative.header.flags = AddressHeaderFlags::Tentative;
        assert!(address_from(&tentative).unwrap().1.is_tentative());

        let failed = address_from(&address(
            AddressFamily::Inet6,
            vec![
                AddressAttribute::Address(v6),
                AddressAttribute::Flags(AddressFlags::Tentative | AddressFlags::Dadfailed),
            ],
        ))
        .unwrap()
        .1;
        assert!(failed.is_duplicate());
        assert!(!failed.is_tentative());

        // A secondary IPv4 address is not temporary; the local address
        // wins over the peer of a point-to-point link.
        let mut v4 = address(
            AddressFamily::Inet,
            vec![
                AddressAttribute::Address("10.0.0.2".parse().unwrap()),
                AddressAttribute::Local("10.0.0.1".parse().unwrap()),
                AddressAttribute::Flags(AddressFlags::Secondary | AddressFlags::Permanent),
            ],
        );
        v4.header.prefix_len = 32;
        let (_, v4) = address_from(&v4).unwrap();
        assert_eq!(v4.prefix().to_string(), "10.0.0.1/32");
        assert!(!v4.is_temporary());

        // Mismatched family or prefix length.
        assert!(
            address_from(&address(
                AddressFamily::Inet,
                vec![AddressAttribute::Address(v6)]
            ))
            .is_none()
        );
        let mut long = address(
            AddressFamily::Inet,
            vec![AddressAttribute::Address("10.0.0.1".parse().unwrap())],
        );
        long.header.prefix_len = 40;
        assert!(address_from(&long).is_none());
        assert!(address_from(&address(AddressFamily::Inet6, Vec::new())).is_none());
    }

    #[test]
    fn wireless_follows_sysfs() {
        let root = std::env::temp_dir().join(format!("istmo-vpn-sysfs-{}", std::process::id()));
        std::fs::create_dir_all(root.join("wlan0/phy80211")).unwrap();
        std::fs::create_dir_all(root.join("wext0/wireless")).unwrap();
        std::fs::create_dir_all(root.join("eth0")).unwrap();
        assert!(is_wireless_in(&root, "wlan0"));
        assert!(is_wireless_in(&root, "wext0"));
        assert!(!is_wireless_in(&root, "eth0"));
        assert!(!is_wireless_in(&root, "missing"));
        assert!(!is_wireless_in(&root, "../wlan0"));
        assert!(!is_wireless_in(&root, ".."));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
