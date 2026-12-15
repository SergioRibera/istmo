//! Windows: each socket is bound to the physical interface with
//! `IP_UNICAST_IF` / `IPV6_UNICAST_IF`, which picks its unicast route
//! among that interface's routes whatever the tunnel installed (as
//! `wireguard-windows` does). A dual-stack IPv6 socket gets both
//! options. Nothing on the host changes, so there is nothing to journal or
//! undo.

use std::io;
use std::os::windows::io::{AsRawSocket, BorrowedSocket};

use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, IP_UNICAST_IF, IPPROTO_IP, IPPROTO_IPV6, IPV6_UNICAST_IF, IPV6_V6ONLY,
    SOCKADDR_STORAGE, SOCKET, SOCKET_ERROR, getsockname, getsockopt, setsockopt,
};

use super::{Gateways, RpFilterChange, SocketBypassConfig, ipv4_unicast_if};
use crate::desktop::Journal;
use crate::desktop::link::LinkError;

/// Sockets are bound to an interface: they need binding again when the
/// default route moves to another one.
pub(super) const BINDS_TO_INTERFACE: bool = true;

/// Stateless: the interfaces live in [`Gateways`].
#[derive(Debug)]
pub(super) struct Bypass;

impl Bypass {
    #[expect(clippy::unnecessary_wraps, reason = "same signature on every platform")]
    pub(super) const fn install(
        _config: &SocketBypassConfig,
        _journal: &Journal,
        _gateways: &Gateways,
    ) -> Result<Self, LinkError> {
        Ok(Self)
    }

    #[expect(
        clippy::unnecessary_wraps,
        clippy::unused_self,
        clippy::needless_pass_by_ref_mut,
        reason = "same signature on every platform"
    )]
    pub(super) const fn follow(
        &mut self,
        _config: &SocketBypassConfig,
        _gateways: &Gateways,
    ) -> Result<bool, LinkError> {
        Ok(false)
    }

    /// Binds `socket` to the gateway interfaces of the families it sends.
    #[expect(clippy::unused_self, reason = "same signature on every platform")]
    pub(super) fn apply(
        &self,
        socket: BorrowedSocket<'_>,
        _config: &SocketBypassConfig,
        gateways: &Gateways,
    ) -> io::Result<()> {
        let raw = raw(socket);
        let [v4, v6] = gateways.indexes();
        match socket_family(raw)? {
            AF_INET => {
                if let Some(index) = v4 {
                    set_u32(raw, IPPROTO_IP, IP_UNICAST_IF, ipv4_unicast_if(index))?;
                }
            }
            AF_INET6 => {
                if let Some(index) = v6 {
                    set_u32(raw, IPPROTO_IPV6, IPV6_UNICAST_IF, index)?;
                }
                if let Some(index) = v4
                    && !get_u32(raw, IPPROTO_IPV6, IPV6_V6ONLY).is_ok_and(|only| only != 0)
                {
                    // IPv4-mapped traffic of a dual-stack socket.
                    set_u32(raw, IPPROTO_IP, IP_UNICAST_IF, ipv4_unicast_if(index))?;
                }
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "not an IPv4 or IPv6 socket",
                ));
            }
        }
        if v4.is_none() && v6.is_none() {
            tracing::debug!("no physical default gateway; socket left as it is");
        }
        Ok(())
    }

    #[expect(
        clippy::unnecessary_wraps,
        clippy::unused_self,
        clippy::needless_pass_by_ref_mut,
        reason = "same signature on every platform"
    )]
    pub(super) const fn uninstall(
        &mut self,
        _config: &SocketBypassConfig,
    ) -> Result<(), LinkError> {
        Ok(())
    }

    #[expect(clippy::unnecessary_wraps, reason = "same signature on every platform")]
    pub(super) const fn recover(
        _config: Option<&SocketBypassConfig>,
        _rp_filter: &[RpFilterChange],
    ) -> Result<(), LinkError> {
        Ok(())
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "a SOCKET is pointer-sized; `as_raw_socket` widens it to u64"
)]
fn raw(socket: BorrowedSocket<'_>) -> SOCKET {
    socket.as_raw_socket() as SOCKET
}

/// The address family `socket` was created with.
fn socket_family(socket: SOCKET) -> io::Result<u16> {
    // SAFETY: an all-zero `SOCKADDR_STORAGE` is a valid value.
    let mut storage: SOCKADDR_STORAGE = unsafe { std::mem::zeroed() };
    let mut len = len_of::<SOCKADDR_STORAGE>();
    // SAFETY: `storage` and `len` outlive the call and `len` holds the
    // storage's size.
    let rc = unsafe { getsockname(socket, (&raw mut storage).cast(), &raw mut len) };
    if rc == SOCKET_ERROR {
        return Err(io::Error::last_os_error());
    }
    Ok(storage.ss_family)
}

fn set_u32(socket: SOCKET, level: i32, name: i32, value: u32) -> io::Result<()> {
    // SAFETY: `value` outlives the call and the length is its size.
    let rc = unsafe {
        setsockopt(
            socket,
            level,
            name,
            (&raw const value).cast(),
            len_of::<u32>(),
        )
    };
    if rc == SOCKET_ERROR {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn get_u32(socket: SOCKET, level: i32, name: i32) -> io::Result<u32> {
    let mut value: u32 = 0;
    let mut len = len_of::<u32>();
    // SAFETY: `value` and `len` outlive the call and `len` holds the size
    // of `value`.
    let rc = unsafe { getsockopt(socket, level, name, (&raw mut value).cast(), &raw mut len) };
    if rc == SOCKET_ERROR {
        return Err(io::Error::last_os_error());
    }
    Ok(value)
}

/// `size_of::<T>()` as Winsock's `int` length.
const fn len_of<T>() -> i32 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        reason = "socket option values and addresses are a few bytes"
    )]
    let len = size_of::<T>() as i32;
    len
}
