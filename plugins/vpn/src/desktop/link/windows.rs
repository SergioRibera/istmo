//! Windows: addresses and routes through IP Helper
//! (`CreateUnicastIpAddressEntry` with DAD skipped, `CreateIpForwardEntry2`
//! on-link through the adapter), keyed by the adapter's LUID. A Wintun
//! adapter is always up.

use std::io;
use std::net::IpAddr;

use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, ERROR_OBJECT_ALREADY_EXISTS, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    CreateIpForwardEntry2, CreateUnicastIpAddressEntry, DeleteIpForwardEntry2,
    DeleteUnicastIpAddressEntry, InitializeIpForwardEntry, InitializeUnicastIpAddressEntry,
    MIB_IPFORWARD_ROW2, MIB_UNICASTIPADDRESS_ROW,
};
use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, IN_ADDR, IN_ADDR_0, IN6_ADDR, IN6_ADDR_0, IpDadStatePreferred, SOCKADDR_IN,
    SOCKADDR_IN6, SOCKADDR_INET,
};

use crate::desktop::{Interface, IpPrefix};

/// Stateless: every call goes straight to IP Helper.
#[derive(Debug)]
pub(super) struct Backend;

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

fn route_row(interface: &Interface, route: IpPrefix) -> MIB_IPFORWARD_ROW2 {
    let mut row: MIB_IPFORWARD_ROW2 = unsafe_zeroed();
    // SAFETY: `row` is a writable MIB_IPFORWARD_ROW2.
    unsafe { InitializeIpForwardEntry(&raw mut row) };
    row.InterfaceLuid = NET_LUID_LH {
        Value: interface.luid(),
    };
    row.DestinationPrefix.Prefix = sockaddr(route.network());
    row.DestinationPrefix.PrefixLength = route.prefix_len();
    // On-link: the unspecified next hop of the destination's family.
    row.NextHop = sockaddr(match route.addr() {
        IpAddr::V4(_) => IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
        IpAddr::V6(_) => IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED),
    });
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
    pub(super) const fn open() -> io::Result<Self> {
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

    pub(super) fn add_route(&mut self, interface: &Interface, route: IpPrefix) -> io::Result<()> {
        let row = route_row(interface, route);
        // SAFETY: `row` is a fully initialized row for the call.
        match unsafe { CreateIpForwardEntry2(&raw const row) } {
            ERROR_OBJECT_ALREADY_EXISTS => Ok(()),
            code => win32(code),
        }
    }

    pub(super) fn remove_route(
        &mut self,
        interface: &Interface,
        route: IpPrefix,
    ) -> io::Result<()> {
        let row = route_row(interface, route);
        // SAFETY: `row` names the route to delete.
        win32(unsafe { DeleteIpForwardEntry2(&raw const row) })
    }
}
