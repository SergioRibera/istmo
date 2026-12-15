//! Windows: `GetAdaptersAddresses` lists every adapter with its alias,
//! LUID, type, operational state, MTU and unicast addresses (prefix
//! length, DAD state, origins and lifetimes).

use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses,
    IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_UNICAST_ADDRESS_LH,
};
use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;

use super::win32::{self, UnicastState};
use super::{InterfaceAddress, InterfacesError, NetworkInterface};
use crate::desktop::{Interface, IpPrefix};

pub(super) fn list() -> Result<Vec<NetworkInterface>, InterfacesError> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    // u64 elements: the adapter structures need 8-byte alignment.
    let mut buf: Vec<u64> = vec![0; 2048];
    loop {
        let mut len = u32::try_from(buf.len() * 8).unwrap_or(u32::MAX);
        // SAFETY: `buf` is writable (and 8-aligned) for `len` bytes.
        let code = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_UNSPEC),
                flags,
                std::ptr::null(),
                buf.as_mut_ptr().cast(),
                &raw mut len,
            )
        };
        match code {
            ERROR_SUCCESS => break,
            ERROR_BUFFER_OVERFLOW => buf.resize(usize::try_from(len).unwrap_or(0) / 8 + 1, 0),
            code => {
                return Err(InterfacesError::os(
                    "list the adapters",
                    std::io::Error::from_raw_os_error(i32::try_from(code).unwrap_or(i32::MAX)),
                ));
            }
        }
    }

    let mut interfaces = Vec::new();
    let mut adapter = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    // SAFETY: GetAdaptersAddresses filled `buf` with a linked list of
    // adapters whose pointers stay valid while `buf` lives.
    while let Some(current) = unsafe { adapter.as_ref() } {
        // SAFETY: as above, for every field read from `current`.
        if let Some(interface) = unsafe { adapter_interface(current) } {
            interfaces.push(interface);
        }
        adapter = current.Next.cast_const();
    }
    Ok(interfaces)
}

/// One adapter of the list; `None` when it has no interface index.
///
/// # Safety
///
/// `adapter` comes from a `GetAdaptersAddresses` list whose buffer is
/// still alive.
unsafe fn adapter_interface(adapter: &IP_ADAPTER_ADDRESSES_LH) -> Option<NetworkInterface> {
    // SAFETY: the union's `IfIndex` view is what the API fills in.
    let ipv4_index = unsafe { adapter.Anonymous1.Anonymous.IfIndex };
    let index = match ipv4_index {
        0 => adapter.Ipv6IfIndex,
        index => index,
    };
    if index == 0 {
        return None;
    }
    // SAFETY: `FriendlyName` is a NUL-terminated string in the buffer.
    let name = unsafe { wide(adapter.FriendlyName) };
    // SAFETY: every bit pattern of the LUID union is a valid u64.
    let luid = unsafe { adapter.Luid.Value };

    let mut addresses = Vec::new();
    let mut unicast = adapter.FirstUnicastAddress.cast_const();
    // SAFETY: the unicast list lives in the same buffer.
    while let Some(current) = unsafe { unicast.as_ref() } {
        // SAFETY: as above.
        if let Some(address) = unsafe { unicast_address(current) } {
            addresses.push(address);
        }
        unicast = current.Next.cast_const();
    }
    Some(NetworkInterface::new(
        Interface { name, index, luid },
        win32::link_flags(adapter.IfType, adapter.OperStatus),
        adapter.Mtu,
        addresses,
    ))
}

/// # Safety
///
/// `address` comes from a live `GetAdaptersAddresses` list.
unsafe fn unicast_address(address: &IP_ADAPTER_UNICAST_ADDRESS_LH) -> Option<InterfaceAddress> {
    let sockaddr = address.Address.lpSockaddr;
    let len = usize::try_from(address.Address.iSockaddrLength).ok()?;
    if sockaddr.is_null() || len < 2 {
        return None;
    }
    // SAFETY: the socket address spans `iSockaddrLength` bytes.
    let bytes = unsafe { std::slice::from_raw_parts(sockaddr.cast::<u8>(), len) };
    let ip = win32::sockaddr_ip(bytes)?;
    let prefix = IpPrefix::new(ip, address.OnLinkPrefixLength).ok()?;
    let state = UnicastState {
        prefix_origin: address.PrefixOrigin,
        suffix_origin: address.SuffixOrigin,
        dad_state: address.DadState,
        preferred_lifetime: address.PreferredLifetime,
    };
    Some(InterfaceAddress::new(prefix, state.flags(ip.is_ipv6())))
}

/// A NUL-terminated UTF-16 string; empty for null.
///
/// # Safety
///
/// `text` is null or points to a NUL-terminated UTF-16 string.
unsafe fn wide(text: *const u16) -> String {
    if text.is_null() {
        return String::new();
    }
    let mut len = 0;
    // SAFETY: the string is NUL-terminated, so every unit up to the NUL
    // is readable.
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `len` units were just read.
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) })
}
