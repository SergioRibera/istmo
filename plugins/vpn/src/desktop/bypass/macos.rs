//! macOS: each socket is bound to the physical interface with
//! `IP_BOUND_IF` / `IPV6_BOUND_IF`. The kernel then routes it with that
//! interface's scoped routes, its default route included, whatever the
//! tunnel installed. Nothing on the host changes, so there is nothing to
//! journal or undo.

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};

use super::{Gateways, RpFilterChange, SocketBypassConfig};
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

    /// Binds `socket` to the gateway interface of its family.
    #[expect(clippy::unused_self, reason = "same signature on every platform")]
    pub(super) fn apply(
        &self,
        socket: BorrowedFd<'_>,
        _config: &SocketBypassConfig,
        gateways: &Gateways,
    ) -> io::Result<()> {
        let ipv6 = match socket_family(socket)? {
            libc::AF_INET => false,
            libc::AF_INET6 => true,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "not an IPv4 or IPv6 socket",
                ));
            }
        };
        let Some(index) = gateways.index_for(ipv6) else {
            tracing::debug!(ipv6, "no physical default gateway; socket left as it is");
            return Ok(());
        };
        let (level, name) = if ipv6 {
            (libc::IPPROTO_IPV6, libc::IPV6_BOUND_IF)
        } else {
            (libc::IPPROTO_IP, libc::IP_BOUND_IF)
        };
        let index = libc::c_int::try_from(index).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "interface index too large")
        })?;
        // SAFETY: `socket` is open for the call, `index` outlives it and the
        // length is its size.
        let rc = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                level,
                name,
                (&raw const index).cast(),
                socklen_of::<libc::c_int>(),
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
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

/// The address family `socket` was created with.
fn socket_family(socket: BorrowedFd<'_>) -> io::Result<libc::c_int> {
    // SAFETY: an all-zero `sockaddr_storage` is a valid value.
    let mut storage: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut len = socklen_of::<libc::sockaddr_storage>();
    // SAFETY: `storage` and `len` outlive the call and `len` holds the
    // storage's size.
    let rc =
        unsafe { libc::getsockname(socket.as_raw_fd(), (&raw mut storage).cast(), &raw mut len) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(libc::c_int::from(storage.ss_family))
}

/// `size_of::<T>()` as a `socklen_t`.
const fn socklen_of<T>() -> libc::socklen_t {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "socket option values and addresses are a few bytes"
    )]
    let len = size_of::<T>() as libc::socklen_t;
    len
}
