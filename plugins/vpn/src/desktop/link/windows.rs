//! Windows: addresses and routes through IP Helper
//! (`CreateUnicastIpAddressEntry` with DAD skipped, `CreateIpForwardEntry2`
//! on-link through the adapter), keyed by the adapter's LUID. A Wintun
//! adapter is always up.

use std::collections::BTreeSet;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, ERROR_OBJECT_ALREADY_EXISTS, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    CreateIpForwardEntry2, CreateUnicastIpAddressEntry, DeleteIpForwardEntry2,
    DeleteUnicastIpAddressEntry, FreeMibTable, GetIpForwardTable2, GetIpInterfaceEntry,
    InitializeIpForwardEntry, InitializeIpInterfaceEntry, InitializeUnicastIpAddressEntry,
    MIB_IPFORWARD_ROW2, MIB_IPFORWARD_TABLE2, MIB_IPINTERFACE_ROW, MIB_UNICASTIPADDRESS_ROW,
};
use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows_sys::Win32::Networking::WinSock::{
    ADDRESS_FAMILY, AF_INET, AF_INET6, IN_ADDR, IN_ADDR_0, IN6_ADDR, IN6_ADDR_0,
    IpDadStatePreferred, SOCKADDR_IN, SOCKADDR_IN6, SOCKADDR_INET,
};

use super::DefaultRoute;
use crate::desktop::{Interface, IpPrefix};

/// Stateless: every call goes straight to IP Helper.
#[derive(Debug)]
pub(crate) struct Backend;

/// A Wintun adapter is up from creation.
#[expect(clippy::unnecessary_wraps, reason = "same signature on every platform")]
pub(super) const fn link_up(_name: &str) -> io::Result<()> {
    Ok(())
}

fn win32(code: u32) -> io::Result<()> {
    match code {
        NO_ERROR => Ok(()),
        ERROR_NOT_FOUND => Err(io::Error::new(
            io::ErrorKind::NotFound,
            io::Error::from_raw_os_error(code.cast_signed()),
        )),
        _ => Err(io::Error::from_raw_os_error(code.cast_signed())),
    }
}

/// `SOCKADDR_INET` holding `ip`.
const fn sockaddr(ip: IpAddr) -> SOCKADDR_INET {
    match ip {
        IpAddr::V4(v4) => SOCKADDR_INET {
            Ipv4: SOCKADDR_IN {
                sin_family: AF_INET,
                sin_port: 0,
                sin_addr: IN_ADDR {
                    S_un: IN_ADDR_0 {
                        S_addr: u32::from_ne_bytes(v4.octets()),
                    },
                },
                sin_zero: [0; 8],
            },
        },
        IpAddr::V6(v6) => SOCKADDR_INET {
            Ipv6: SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                sin6_port: 0,
                sin6_flowinfo: 0,
                sin6_addr: IN6_ADDR {
                    u: IN6_ADDR_0 { Byte: v6.octets() },
                },
                Anonymous: unsafe_zeroed(),
            },
        },
    }
}

const fn unsafe_zeroed<T: Copy>() -> T {
    // SAFETY: only used for IP Helper plain-data rows and unions, for which
    // all zeroes is a valid value (the documented "initialize" state).
    unsafe { std::mem::zeroed() }
}

fn address_row(interface: &Interface, address: IpPrefix) -> MIB_UNICASTIPADDRESS_ROW {
    let mut row: MIB_UNICASTIPADDRESS_ROW = unsafe_zeroed();
    // SAFETY: `row` is a writable MIB_UNICASTIPADDRESS_ROW.
    unsafe { InitializeUnicastIpAddressEntry(&raw mut row) };
    row.Address = sockaddr(address.addr());
    row.InterfaceLuid = NET_LUID_LH {
        Value: interface.luid(),
    };
    row.OnLinkPrefixLength = address.prefix_len();
    row.DadState = IpDadStatePreferred;
    row
}

fn route_row(
    interface: &Interface,
    route: IpPrefix,
    gateway: Option<IpAddr>,
) -> MIB_IPFORWARD_ROW2 {
    let mut row: MIB_IPFORWARD_ROW2 = unsafe_zeroed();
    // SAFETY: `row` is a writable MIB_IPFORWARD_ROW2.
    unsafe { InitializeIpForwardEntry(&raw mut row) };
    row.InterfaceLuid = NET_LUID_LH {
        Value: interface.luid(),
    };
    row.DestinationPrefix.Prefix = sockaddr(route.network());
    row.DestinationPrefix.PrefixLength = route.prefix_len();
    // On-link without a gateway: the unspecified next hop of the family.
    row.NextHop = sockaddr(gateway.unwrap_or_else(|| match route.addr() {
        IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
    }));
    row.Metric = 0;
    row
}

#[expect(
    clippy::unused_self,
    clippy::needless_pass_by_ref_mut,
    reason = "same signatures as the stateful Linux and macOS backends"
)]
impl Backend {
    #[expect(clippy::unnecessary_wraps, reason = "same signature on every platform")]
    pub(crate) const fn open() -> io::Result<Self> {
        Ok(Self)
    }

    pub(super) fn add_address(
        &mut self,
        interface: &Interface,
        address: IpPrefix,
    ) -> io::Result<()> {
        let row = address_row(interface, address);
        // SAFETY: `row` is a fully initialized row for the call.
        match unsafe { CreateUnicastIpAddressEntry(&raw const row) } {
            ERROR_OBJECT_ALREADY_EXISTS => Ok(()),
            code => win32(code),
        }
    }

    pub(super) fn remove_address(
        &mut self,
        interface: &Interface,
        address: IpPrefix,
    ) -> io::Result<()> {
        let row = address_row(interface, address);
        // SAFETY: `row` names the address to delete.
        win32(unsafe { DeleteUnicastIpAddressEntry(&raw const row) })
    }

    pub(crate) fn add_route(
        &mut self,
        interface: &Interface,
        route: IpPrefix,
        gateway: Option<IpAddr>,
    ) -> io::Result<()> {
        let row = route_row(interface, route, gateway);
        // SAFETY: `row` is a fully initialized row for the call.
        match unsafe { CreateIpForwardEntry2(&raw const row) } {
            ERROR_OBJECT_ALREADY_EXISTS => Ok(()),
            code => win32(code),
        }
    }

    pub(crate) fn remove_route(
        &mut self,
        interface: &Interface,
        route: IpPrefix,
        gateway: Option<IpAddr>,
    ) -> io::Result<()> {
        let row = route_row(interface, route, gateway);
        // SAFETY: `row` names the route to delete.
        win32(unsafe { DeleteIpForwardEntry2(&raw const row) })
    }

    /// The destinations of every other interface's routes, both families.
    /// Single addresses are left out: Windows keeps one for each of the
    /// host's own addresses.
    pub(crate) fn routes_outside(&mut self, tunnel: &Interface) -> io::Result<BTreeSet<IpPrefix>> {
        let mut routes = BTreeSet::new();
        for family in [AF_INET, AF_INET6] {
            each_route(family, |row| {
                // SAFETY: a LUID is plain data; `Value` views all of it.
                let luid = unsafe { row.InterfaceLuid.Value };
                if luid == tunnel.luid() {
                    return;
                }
                let prefix = &row.DestinationPrefix;
                let route = ip_of(&prefix.Prefix)
                    .and_then(|ip| IpPrefix::new(ip, prefix.PrefixLength).ok())
                    .filter(|route| *route != IpPrefix::host(route.addr()));
                routes.extend(route.map(|route| route.truncated()));
            })?;
        }
        Ok(routes)
    }

    /// Every default route of one family, with its effective metric
    /// (route metric plus interface metric).
    pub(super) fn default_routes(&mut self, ipv6: bool) -> io::Result<Vec<DefaultRoute>> {
        let family = if ipv6 { AF_INET6 } else { AF_INET };
        let mut routes = Vec::new();
        each_route(family, |row| {
            if row.DestinationPrefix.PrefixLength != 0 {
                return;
            }
            routes.push(DefaultRoute {
                index: row.InterfaceIndex,
                gateway: next_hop(&row.NextHop),
                metric: row
                    .Metric
                    .saturating_add(interface_metric(row.InterfaceLuid, family)),
            });
        })?;
        Ok(routes)
    }
}

/// Runs `visit` on every route of `family`.
fn each_route(family: ADDRESS_FAMILY, visit: impl FnMut(&MIB_IPFORWARD_ROW2)) -> io::Result<()> {
    let mut table: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
    // SAFETY: `table` receives a table the call allocates.
    win32(unsafe { GetIpForwardTable2(family, &raw mut table) })?;
    // SAFETY: on success `table` points to `NumEntries` rows, valid until
    // FreeMibTable.
    unsafe {
        let count = usize::try_from((*table).NumEntries).unwrap_or(0);
        std::slice::from_raw_parts((*table).Table.as_ptr(), count)
            .iter()
            .for_each(visit);
        FreeMibTable(table.cast());
    }
    Ok(())
}

/// The interface metric of `luid` for `family` (0 when unknown).
fn interface_metric(luid: NET_LUID_LH, family: ADDRESS_FAMILY) -> u32 {
    let mut row: MIB_IPINTERFACE_ROW = unsafe_zeroed();
    // SAFETY: `row` is a writable MIB_IPINTERFACE_ROW.
    unsafe { InitializeIpInterfaceEntry(&raw mut row) };
    row.Family = family;
    row.InterfaceLuid = luid;
    // SAFETY: `row` names the interface and family to read.
    if unsafe { GetIpInterfaceEntry(&raw mut row) } == NO_ERROR {
        row.Metric
    } else {
        0
    }
}

/// The gateway in a next hop, `None` when unspecified (on-link).
fn next_hop(hop: &SOCKADDR_INET) -> Option<IpAddr> {
    ip_of(hop).filter(|ip| !ip.is_unspecified())
}

/// The address in `hop`, `None` for another family.
fn ip_of(hop: &SOCKADDR_INET) -> Option<IpAddr> {
    // SAFETY: `si_family` is the shared first field of every variant.
    let family = unsafe { hop.si_family };
    if family == AF_INET {
        // SAFETY: an AF_INET next hop is the Ipv4 variant.
        Some(IpAddr::V4(Ipv4Addr::from(
            unsafe { hop.Ipv4.sin_addr.S_un.S_addr }.to_ne_bytes(),
        )))
    } else if family == AF_INET6 {
        // SAFETY: an AF_INET6 next hop is the Ipv6 variant.
        Some(IpAddr::V6(Ipv6Addr::from(unsafe {
            hop.Ipv6.sin6_addr.u.Byte
        })))
    } else {
        None
    }
}
