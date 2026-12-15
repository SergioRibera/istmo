//! The host's network interfaces and their unicast addresses, as one
//! snapshot.
//!
//! | OS | Source |
//! | -- | ------ |
//! | Linux | rtnetlink `RTM_GETLINK` / `RTM_GETADDR` dumps; wireless from `/sys/class/net/<name>/phy80211` or `wireless` |
//! | macOS | `getifaddrs`; IPv6 address flags through `SIOCGIFAFLAG_IN6`, wireless through `SIOCGIFMEDIA` |
//! | Windows | `GetAdaptersAddresses` |
//!
//! A snapshot does not follow changes: take a new one when
//! [`NetworkMonitor::changed`](super::NetworkMonitor::changed) resolves.

#[cfg(any(target_os = "macos", test))]
mod darwin;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "windows", test))]
mod win32;
#[cfg(target_os = "windows")]
mod windows;

use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};

#[cfg(target_os = "linux")]
use linux as imp;
#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(target_os = "windows")]
use windows as imp;

use super::tun::OwnTunnels;
use super::{Interface, IpPrefix};

/// Every network interface of the host with its state and unicast
/// addresses, read at one moment.
///
/// ```no_run
/// # fn run() -> Result<(), Box<dyn std::error::Error>> {
/// use istmo_vpn::desktop::{CandidateFilter, NetworkInterfaces};
///
/// let interfaces = NetworkInterfaces::snapshot()?;
/// for interface in &interfaces {
///     for address in interface.addresses() {
///         println!("{} {} {:?}", interface.name(), address.prefix(), address.scope());
///     }
/// }
/// // The addresses to offer peers as direct endpoints, best first.
/// let port = 41_641;
/// let endpoints: Vec<_> = interfaces
///     .endpoint_candidates(CandidateFilter::default())
///     .iter()
///     .map(|candidate| candidate.socket_addr(port))
///     .collect();
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkInterfaces {
    interfaces: Vec<NetworkInterface>,
}

impl NetworkInterfaces {
    /// Reads every interface and its unicast addresses, ordered by
    /// interface index. The kernel (Linux, macOS) or IP Helper (Windows)
    /// answers inline; no privileges are needed.
    ///
    /// # Errors
    ///
    /// [`InterfacesError`] when the OS refuses the listing.
    pub fn snapshot() -> Result<Self, InterfacesError> {
        let mut interfaces = imp::list()?;
        for interface in &mut interfaces {
            if OwnTunnels::contains(interface.interface.index()) {
                interface.flags = interface.flags.with(LinkFlags::ISTMO_TUNNEL);
            }
        }
        interfaces.sort_by_key(NetworkInterface::index);
        Ok(Self { interfaces })
    }

    /// The interfaces, by index.
    #[must_use]
    pub fn as_slice(&self) -> &[NetworkInterface] {
        &self.interfaces
    }

    /// Iterates over the interfaces, by index.
    pub fn iter(&self) -> std::slice::Iter<'_, NetworkInterface> {
        self.interfaces.iter()
    }

    /// The interface with index `index`.
    #[must_use]
    pub fn by_index(&self, index: u32) -> Option<&NetworkInterface> {
        self.interfaces
            .iter()
            .find(|interface| interface.index() == index)
    }

    /// The interface named `name` (the adapter alias on Windows).
    #[must_use]
    pub fn by_name(&self, name: &str) -> Option<&NetworkInterface> {
        self.interfaces
            .iter()
            .find(|interface| interface.name() == name)
    }

    /// The addresses a peer could reach this host on directly, best
    /// first.
    ///
    /// Kept: addresses of interfaces that are up and running, not
    /// loopback and not a tunnel a live [`Tun`](super::Tun) of this
    /// process created; global or private
    /// ([`AddressScope::Global`], [`AddressScope::Private`]) and
    /// link-local only when `filter` asks; never tentative, duplicate or
    /// deprecated. Order: global, then private, then link-local; within
    /// each, stable addresses before temporary ones, then by interface
    /// index and the order the OS lists the addresses in.
    #[must_use]
    pub fn endpoint_candidates(&self, filter: CandidateFilter) -> Vec<EndpointCandidate<'_>> {
        let mut candidates: Vec<EndpointCandidate<'_>> = self
            .interfaces
            .iter()
            .filter(|interface| interface.offers_endpoints())
            .flat_map(|interface| {
                interface
                    .addresses
                    .iter()
                    .filter(|address| filter.admits(address))
                    .map(move |address| EndpointCandidate { interface, address })
            })
            .collect();
        candidates.sort_by_key(|candidate| {
            (
                candidate.address.scope.preference(),
                candidate.address.is_temporary(),
            )
        });
        candidates
    }
}

impl<'a> IntoIterator for &'a NetworkInterfaces {
    type Item = &'a NetworkInterface;
    type IntoIter = std::slice::Iter<'a, NetworkInterface>;

    fn into_iter(self) -> Self::IntoIter {
        self.interfaces.iter()
    }
}

impl IntoIterator for NetworkInterfaces {
    type Item = NetworkInterface;
    type IntoIter = std::vec::IntoIter<NetworkInterface>;

    fn into_iter(self) -> Self::IntoIter {
        self.interfaces.into_iter()
    }
}

/// The state of an interface, as a set of bits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) struct LinkFlags(u8);

impl LinkFlags {
    pub(crate) const NONE: Self = Self(0);
    /// Administratively up.
    pub(crate) const UP: Self = Self(1);
    /// Operationally up: carrier present, ready to pass packets.
    pub(crate) const RUNNING: Self = Self(1 << 1);
    pub(crate) const LOOPBACK: Self = Self(1 << 2);
    pub(crate) const POINT_TO_POINT: Self = Self(1 << 3);
    pub(crate) const WIRELESS: Self = Self(1 << 4);
    /// A tunnel a live [`Tun`](super::Tun) of this process created.
    pub(crate) const ISTMO_TUNNEL: Self = Self(1 << 5);

    #[must_use]
    pub(crate) const fn with(self, flag: Self) -> Self {
        Self(self.0 | flag.0)
    }

    #[must_use]
    pub(crate) const fn with_if(self, flag: Self, on: bool) -> Self {
        if on { self.with(flag) } else { self }
    }

    #[must_use]
    pub(crate) const fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 == flag.0
    }
}

/// One network interface of a [`NetworkInterfaces`] snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkInterface {
    interface: Interface,
    flags: LinkFlags,
    mtu: u32,
    addresses: Vec<InterfaceAddress>,
}

impl NetworkInterface {
    pub(crate) const fn new(
        interface: Interface,
        flags: LinkFlags,
        mtu: u32,
        addresses: Vec<InterfaceAddress>,
    ) -> Self {
        Self {
            interface,
            flags,
            mtu,
            addresses,
        }
    }

    /// The interface, to pass to the other desktop primitives.
    #[must_use]
    pub const fn interface(&self) -> &Interface {
        &self.interface
    }

    /// Interface name (the adapter alias on Windows).
    #[must_use]
    pub fn name(&self) -> &str {
        self.interface.name()
    }

    /// Interface index.
    #[must_use]
    pub const fn index(&self) -> u32 {
        self.interface.index()
    }

    /// MTU in bytes as the OS reports it (Windows reports `u32::MAX` for
    /// its loopback).
    #[must_use]
    pub const fn mtu(&self) -> u32 {
        self.mtu
    }

    /// Administratively up (`IFF_UP`; on Windows, operationally up).
    #[must_use]
    pub const fn is_up(&self) -> bool {
        self.flags.contains(LinkFlags::UP)
    }

    /// Operationally up: the link has a carrier and passes packets
    /// (`IFF_RUNNING`; on Windows `IfOperStatusUp`).
    #[must_use]
    pub const fn is_running(&self) -> bool {
        self.flags.contains(LinkFlags::RUNNING)
    }

    /// The loopback interface.
    #[must_use]
    pub const fn is_loopback(&self) -> bool {
        self.flags.contains(LinkFlags::LOOPBACK)
    }

    /// A point-to-point link: TUN devices, `utun`, PPP, other VPNs'
    /// tunnels (`IFF_POINTOPOINT`; on Windows PPP and tunnel interface
    /// types).
    #[must_use]
    pub const fn is_point_to_point(&self) -> bool {
        self.flags.contains(LinkFlags::POINT_TO_POINT)
    }

    /// A Wi-Fi interface: Linux cfg80211 / wireless extensions devices,
    /// macOS interfaces with IEEE 802.11 media, Windows `IF_TYPE_IEEE80211`.
    /// `false` where the OS does not say.
    #[must_use]
    pub const fn is_wireless(&self) -> bool {
        self.flags.contains(LinkFlags::WIRELESS)
    }

    /// A tunnel a live [`Tun`](super::Tun) of this process created.
    /// Tunnels of other processes (another istmo service included) are
    /// not marked.
    #[must_use]
    pub const fn is_istmo_tunnel(&self) -> bool {
        self.flags.contains(LinkFlags::ISTMO_TUNNEL)
    }

    /// Unicast addresses, in the order the OS lists them.
    #[must_use]
    pub fn addresses(&self) -> &[InterfaceAddress] {
        &self.addresses
    }

    /// Whether the addresses of this interface may be offered to peers.
    const fn offers_endpoints(&self) -> bool {
        self.is_up() && self.is_running() && !self.is_loopback() && !self.is_istmo_tunnel()
    }
}

impl fmt::Display for NetworkInterface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.interface.fmt(f)
    }
}

/// State bits of an address.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) struct AddrFlags(u8);

impl AddrFlags {
    pub(crate) const NONE: Self = Self(0);
    /// An IPv6 privacy address (RFC 8981), rotated by the OS.
    pub(crate) const TEMPORARY: Self = Self(1);
    /// Past its preferred lifetime: valid, but not for new connections.
    pub(crate) const DEPRECATED: Self = Self(1 << 1);
    /// Duplicate address detection has not finished.
    pub(crate) const TENTATIVE: Self = Self(1 << 2);
    /// Duplicate address detection found another node using it.
    pub(crate) const DUPLICATE: Self = Self(1 << 3);

    #[must_use]
    pub(crate) const fn with_if(self, flag: Self, on: bool) -> Self {
        if on { Self(self.0 | flag.0) } else { self }
    }

    #[must_use]
    pub(crate) const fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 == flag.0
    }
}

/// A unicast address of an interface, with its on-link prefix length.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InterfaceAddress {
    prefix: IpPrefix,
    scope: AddressScope,
    flags: AddrFlags,
}

impl InterfaceAddress {
    pub(crate) const fn new(prefix: IpPrefix, flags: AddrFlags) -> Self {
        Self {
            prefix,
            scope: AddressScope::of(prefix.addr()),
            flags,
        }
    }

    /// The address with its on-link prefix length (`192.168.1.20/24`).
    #[must_use]
    pub const fn prefix(&self) -> IpPrefix {
        self.prefix
    }

    /// The address.
    #[must_use]
    pub const fn ip(&self) -> IpAddr {
        self.prefix.addr()
    }

    /// Where the address is meaningful.
    #[must_use]
    pub const fn scope(&self) -> AddressScope {
        self.scope
    }

    /// Link-local: `169.254.0.0/16`, `fe80::/10`.
    #[must_use]
    pub const fn is_link_local(&self) -> bool {
        matches!(self.scope, AddressScope::LinkLocal)
    }

    /// An IPv6 temporary (privacy) address the OS rotates.
    #[must_use]
    pub const fn is_temporary(&self) -> bool {
        self.flags.contains(AddrFlags::TEMPORARY)
    }

    /// Past its preferred lifetime: still valid, not used for new
    /// connections.
    #[must_use]
    pub const fn is_deprecated(&self) -> bool {
        self.flags.contains(AddrFlags::DEPRECATED)
    }

    /// Duplicate address detection is still running; the address cannot
    /// be bound yet.
    #[must_use]
    pub const fn is_tentative(&self) -> bool {
        self.flags.contains(AddrFlags::TENTATIVE)
    }

    /// Duplicate address detection failed; the address is unusable.
    #[must_use]
    pub const fn is_duplicate(&self) -> bool {
        self.flags.contains(AddrFlags::DUPLICATE)
    }
}

/// Where an address is meaningful, from the address itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum AddressScope {
    /// `127.0.0.0/8`, `::1`.
    Loopback,
    /// `169.254.0.0/16`, `fe80::/10`: usable only on the link, IPv6 with
    /// the interface as scope id.
    LinkLocal,
    /// Not routed on the internet: RFC 1918 (`10/8`, `172.16/12`,
    /// `192.168/16`), the RFC 6598 shared space of carrier-grade NAT
    /// (`100.64/10`), IPv6 unique local (`fc00::/7`) and the deprecated
    /// site-local (`fec0::/10`) addresses.
    Private,
    /// Any other unicast address.
    Global,
}

impl AddressScope {
    /// The scope of `ip`; IPv4-mapped IPv6 addresses get their IPv4
    /// address's scope.
    #[must_use]
    pub const fn of(ip: IpAddr) -> Self {
        match ip {
            IpAddr::V4(v4) => Self::of_v4(v4),
            IpAddr::V6(v6) => Self::of_v6(v6),
        }
    }

    const fn of_v4(ip: Ipv4Addr) -> Self {
        let [a, b, ..] = ip.octets();
        if ip.is_loopback() {
            Self::Loopback
        } else if ip.is_link_local() {
            Self::LinkLocal
        } else if ip.is_private() || (a == 100 && b & 0xc0 == 64) {
            Self::Private
        } else {
            Self::Global
        }
    }

    const fn of_v6(ip: Ipv6Addr) -> Self {
        let first = ip.segments()[0];
        if ip.is_loopback() {
            Self::Loopback
        } else if let Some(v4) = ip.to_ipv4_mapped() {
            Self::of_v4(v4)
        } else if ip.is_unicast_link_local() {
            Self::LinkLocal
        } else if ip.is_unique_local() || first & 0xffc0 == 0xfec0 {
            Self::Private
        } else {
            Self::Global
        }
    }

    /// Rank in [`NetworkInterfaces::endpoint_candidates`] (lower first).
    const fn preference(self) -> u8 {
        match self {
            Self::Global => 0,
            Self::Private => 1,
            Self::LinkLocal => 2,
            Self::Loopback => 3,
        }
    }
}

/// Which addresses [`NetworkInterfaces::endpoint_candidates`] keeps
/// beyond the fixed rules. The default keeps both families and
/// temporary addresses, and no link-local ones.
///
/// ```
/// use istmo_vpn::desktop::CandidateFilter;
///
/// let lan_v6 = CandidateFilter::default().ipv4(false).link_local(true);
/// # let _ = lan_v6;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent switches of a filter, each set by its own builder method"
)]
pub struct CandidateFilter {
    ipv4: bool,
    ipv6: bool,
    link_local: bool,
    temporary: bool,
}

impl Default for CandidateFilter {
    fn default() -> Self {
        Self {
            ipv4: true,
            ipv6: true,
            link_local: false,
            temporary: true,
        }
    }
}

impl CandidateFilter {
    /// Keep IPv4 addresses (default `true`).
    #[must_use]
    pub const fn ipv4(mut self, keep: bool) -> Self {
        self.ipv4 = keep;
        self
    }

    /// Keep IPv6 addresses (default `true`).
    #[must_use]
    pub const fn ipv6(mut self, keep: bool) -> Self {
        self.ipv6 = keep;
        self
    }

    /// Keep link-local addresses (default `false`): reachable only from
    /// the same link, IPv6 ones only with the interface as scope id.
    #[must_use]
    pub const fn link_local(mut self, keep: bool) -> Self {
        self.link_local = keep;
        self
    }

    /// Keep IPv6 temporary (privacy) addresses (default `true`). They are
    /// rotated, so an endpoint built on one changes about daily.
    #[must_use]
    pub const fn temporary(mut self, keep: bool) -> Self {
        self.temporary = keep;
        self
    }

    const fn admits(self, address: &InterfaceAddress) -> bool {
        let ip = address.ip();
        let family = match ip {
            IpAddr::V4(_) => self.ipv4,
            IpAddr::V6(_) => self.ipv6,
        };
        let scope = match address.scope {
            AddressScope::Global | AddressScope::Private => true,
            AddressScope::LinkLocal => self.link_local,
            AddressScope::Loopback => false,
        };
        family
            && scope
            && !ip.is_unspecified()
            && !ip.is_multicast()
            && (self.temporary || !address.is_temporary())
            && !address.is_deprecated()
            && !address.is_tentative()
            && !address.is_duplicate()
    }
}

/// An address [`NetworkInterfaces::endpoint_candidates`] picked, with the
/// interface it is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointCandidate<'a> {
    interface: &'a NetworkInterface,
    address: &'a InterfaceAddress,
}

impl<'a> EndpointCandidate<'a> {
    /// The interface the address is on.
    #[must_use]
    pub const fn interface(&self) -> &'a NetworkInterface {
        self.interface
    }

    /// The address and its flags.
    #[must_use]
    pub const fn address(&self) -> &'a InterfaceAddress {
        self.address
    }

    /// The address.
    #[must_use]
    pub const fn ip(&self) -> IpAddr {
        self.address.ip()
    }

    /// The IPv6 scope id the address needs: the interface index for a
    /// link-local IPv6 address, `0` otherwise.
    #[must_use]
    pub const fn scope_id(&self) -> u32 {
        match self.address.ip() {
            IpAddr::V6(_) if self.address.is_link_local() => self.interface.index(),
            IpAddr::V4(_) | IpAddr::V6(_) => 0,
        }
    }

    /// The address with `port`, carrying the scope id of a link-local
    /// IPv6 address.
    #[must_use]
    pub const fn socket_addr(&self, port: u16) -> SocketAddr {
        match self.address.ip() {
            IpAddr::V4(v4) => SocketAddr::new(IpAddr::V4(v4), port),
            IpAddr::V6(v6) => SocketAddr::V6(SocketAddrV6::new(v6, port, 0, self.scope_id())),
        }
    }
}

/// Why the interfaces could not be listed.
#[derive(Debug)]
pub struct InterfacesError {
    op: &'static str,
    source: io::Error,
}

impl InterfacesError {
    pub(crate) const fn os(op: &'static str, source: io::Error) -> Self {
        Self { op, source }
    }

    /// What was being done.
    #[must_use]
    pub const fn op(&self) -> &'static str {
        self.op
    }

    /// The OS error.
    #[must_use]
    pub const fn io_error(&self) -> &io::Error {
        &self.source
    }
}

impl fmt::Display for InterfacesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} failed", self.op)
    }
}

impl std::error::Error for InterfacesError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interface(
        index: u32,
        flags: LinkFlags,
        addresses: &[(&str, AddrFlags)],
    ) -> NetworkInterface {
        NetworkInterface::new(
            Interface {
                name: format!("if{index}"),
                index,
                #[cfg(target_os = "windows")]
                luid: u64::from(index),
            },
            flags,
            1500,
            addresses
                .iter()
                .map(|(prefix, flags)| InterfaceAddress::new(prefix.parse().unwrap(), *flags))
                .collect(),
        )
    }

    const fn live() -> LinkFlags {
        LinkFlags::UP.with(LinkFlags::RUNNING)
    }

    const fn plain() -> AddrFlags {
        AddrFlags::NONE
    }

    #[test]
    fn scopes_follow_the_address() {
        let scope = |ip: &str| AddressScope::of(ip.parse().unwrap());
        assert_eq!(scope("127.0.0.1"), AddressScope::Loopback);
        assert_eq!(scope("::1"), AddressScope::Loopback);
        assert_eq!(scope("169.254.3.4"), AddressScope::LinkLocal);
        assert_eq!(scope("fe80::1"), AddressScope::LinkLocal);
        assert_eq!(scope("10.1.2.3"), AddressScope::Private);
        assert_eq!(scope("172.31.0.1"), AddressScope::Private);
        assert_eq!(scope("192.168.1.20"), AddressScope::Private);
        assert_eq!(scope("100.64.0.1"), AddressScope::Private);
        assert_eq!(scope("100.127.255.254"), AddressScope::Private);
        assert_eq!(scope("100.128.0.1"), AddressScope::Global);
        assert_eq!(scope("fd7a:115c::1"), AddressScope::Private);
        assert_eq!(scope("fec0::1"), AddressScope::Private);
        assert_eq!(scope("::ffff:192.168.1.1"), AddressScope::Private);
        assert_eq!(scope("2001:db8::1"), AddressScope::Global);
        assert_eq!(scope("203.0.113.9"), AddressScope::Global);
    }

    #[test]
    fn candidates_skip_unusable_interfaces_and_addresses_and_rank_the_rest() {
        let temporary = plain().with_if(AddrFlags::TEMPORARY, true);
        let interfaces = NetworkInterfaces {
            interfaces: vec![
                interface(
                    1,
                    live().with(LinkFlags::LOOPBACK),
                    &[("127.0.0.1/8", plain())],
                ),
                interface(
                    2,
                    live(),
                    &[
                        ("192.168.1.20/24", plain()),
                        ("fe80::1/64", plain()),
                        ("2001:db8::aaaa/64", temporary),
                        ("2001:db8::1/64", plain()),
                        (
                            "2001:db8::dead/64",
                            plain().with_if(AddrFlags::DEPRECATED, true),
                        ),
                        (
                            "2001:db8::beef/64",
                            plain().with_if(AddrFlags::TENTATIVE, true),
                        ),
                        (
                            "2001:db8::bad/64",
                            plain().with_if(AddrFlags::DUPLICATE, true),
                        ),
                    ],
                ),
                // Administratively up, no carrier.
                interface(3, LinkFlags::UP, &[("198.51.100.3/24", plain())]),
                interface(
                    4,
                    live().with(LinkFlags::ISTMO_TUNNEL),
                    &[("100.64.0.7/32", plain())],
                ),
                interface(5, live(), &[("203.0.113.9/24", plain())]),
            ],
        };
        let ips = |filter: CandidateFilter| -> Vec<String> {
            interfaces
                .endpoint_candidates(filter)
                .iter()
                .map(|candidate| candidate.ip().to_string())
                .collect()
        };
        assert_eq!(
            ips(CandidateFilter::default()),
            [
                "2001:db8::1",
                "203.0.113.9",
                "2001:db8::aaaa",
                "192.168.1.20"
            ]
        );
        assert_eq!(
            ips(CandidateFilter::default().temporary(false).ipv4(false)),
            ["2001:db8::1"]
        );
        assert_eq!(
            ips(CandidateFilter::default().ipv6(false).link_local(true)),
            ["203.0.113.9", "192.168.1.20"]
        );
        let with_link_local =
            interfaces.endpoint_candidates(CandidateFilter::default().link_local(true));
        let last = with_link_local.last().unwrap();
        assert_eq!(last.ip().to_string(), "fe80::1");
        assert_eq!(last.scope_id(), 2);
        assert_eq!(last.socket_addr(7).to_string(), "[fe80::1%2]:7");
        assert_eq!(with_link_local[0].scope_id(), 0);

        assert_eq!(interfaces.by_name("if5").unwrap().index(), 5);
        assert!(interfaces.by_index(4).unwrap().is_istmo_tunnel());
        assert!(interfaces.by_index(9).is_none());
        assert_eq!(interfaces.iter().count(), 5);
    }
}
