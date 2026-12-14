//! The tunnel interface as Rust holds it, and the [`TunnelClient`]
//! helpers that produce it.

#[cfg(any(target_os = "ios", target_os = "macos", target_os = "tvos"))]
mod utun;

use std::fmt;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};

use istmo_core::IstmoError;

use crate::{Established, TunnelClient, TunnelConfig, TunnelError};

/// How packets are framed on a [`TunDevice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Framing {
    /// One bare IP packet per `read` / `write` (Android).
    RawIp,
    /// Every packet is preceded by a 4-byte protocol family in network
    /// order (`AF_INET` 2, `AF_INET6` 30), as Darwin `utun` sockets
    /// require (iOS).
    AfPrefixed,
}

#[derive(Debug)]
enum Fd {
    Owned(OwnedFd),
    /// The iOS provider's `utun`: open as long as the provider runs, closed
    /// by `NetworkExtension`, never by Rust.
    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "tvos"))]
    Borrowed(RawFd),
}

/// The tunnel interface: read packets the OS routes into the tunnel,
/// write packets coming out of it.
///
/// * Android: the descriptor `VpnService.Builder.establish()` returned,
///   detached from its `ParcelFileDescriptor`. Owned: dropping the device
///   closes it, which tears the interface down. Non-blocking.
/// * iOS: the `utun` socket `NetworkExtension` created for the provider,
///   found by scanning the process's descriptors for the `utun` kernel
///   control (`com.apple.net.utun_control`). Borrowed: valid while the
///   provider runs; dropping the device leaves it open.
///
/// The iOS descriptor is not public API: Apple documents only
/// `NEPacketTunnelFlow` (`packetFlow.readPackets` / `writePackets`).
/// `WireGuard` and others ship the descriptor approach in the App Store; it
/// avoids copying every packet through Objective-C objects, but a future
/// iOS could hide or change the socket, in which case
/// [`TunnelClient::open`] fails with [`OpenError::NoDescriptor`].
#[derive(Debug)]
pub struct TunDevice {
    fd: Fd,
    framing: Framing,
}

impl TunDevice {
    /// How packets on this device are framed.
    #[must_use]
    pub const fn framing(&self) -> Framing {
        self.framing
    }

    /// Whether dropping the device closes the descriptor (Android).
    #[must_use]
    pub const fn is_owned(&self) -> bool {
        matches!(self.fd, Fd::Owned(_))
    }

    /// The descriptor, when Rust owns it.
    ///
    /// # Errors
    /// Hands the device back when it borrows the iOS provider's `utun`.
    pub fn into_owned_fd(self) -> Result<OwnedFd, Self> {
        match self.fd {
            Fd::Owned(fd) => Ok(fd),
            #[cfg(any(target_os = "ios", target_os = "macos", target_os = "tvos"))]
            Fd::Borrowed(_) => Err(self),
        }
    }

    fn from_established(established: Established) -> Result<Self, OpenError> {
        match established.fd {
            Some(raw) if raw >= 0 => {
                // SAFETY: `Tunnel::establish` hands over a descriptor
                // detached from its `ParcelFileDescriptor`: nothing else
                // owns or closes it, so adopting it here is the single
                // ownership transfer.
                let fd = unsafe { OwnedFd::from_raw_fd(raw) };
                Ok(Self {
                    fd: Fd::Owned(fd),
                    framing: Framing::RawIp,
                })
            }
            Some(raw) => Err(OpenError::NoDescriptor(format!(
                "establish returned descriptor {raw}"
            ))),
            None => Self::provider_utun(),
        }
    }

    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "tvos"))]
    fn provider_utun() -> Result<Self, OpenError> {
        utun::find_provider_utun()
            .map(|raw| Self {
                fd: Fd::Borrowed(raw),
                framing: Framing::AfPrefixed,
            })
            .ok_or_else(|| OpenError::NoDescriptor("no utun control socket in this process".into()))
    }

    #[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "tvos")))]
    fn provider_utun() -> Result<Self, OpenError> {
        Err(OpenError::NoDescriptor(
            "the native side returned no descriptor".into(),
        ))
    }
}

impl AsRawFd for TunDevice {
    fn as_raw_fd(&self) -> RawFd {
        match &self.fd {
            Fd::Owned(fd) => fd.as_raw_fd(),
            #[cfg(any(target_os = "ios", target_os = "macos", target_os = "tvos"))]
            Fd::Borrowed(raw) => *raw,
        }
    }
}

impl AsFd for TunDevice {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match &self.fd {
            Fd::Owned(fd) => fd.as_fd(),
            // SAFETY: the provider keeps its `utun` open for as long as the
            // tunnel runs, which outlives any use of this device: the
            // handler drops it in `TunnelHandler::stop`, before
            // `NetworkExtension` closes the socket.
            #[cfg(any(target_os = "ios", target_os = "macos", target_os = "tvos"))]
            Fd::Borrowed(raw) => unsafe { BorrowedFd::borrow_raw(*raw) },
        }
    }
}

/// Why [`TunnelClient::open`] produced no [`TunDevice`].
#[derive(Debug)]
#[non_exhaustive]
pub enum OpenError {
    /// The configuration failed validation; nothing was sent.
    Config(crate::ConfigError),
    /// The native side refused.
    Tunnel(TunnelError),
    /// The call did not reach the native side.
    Transport(IstmoError),
    /// Settings applied, but no tunnel descriptor was found.
    NoDescriptor(String),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(err) => write!(f, "invalid tunnel configuration: {err}"),
            Self::Tunnel(err) => write!(f, "establishing the tunnel failed: {err}"),
            Self::Transport(err) => write!(f, "establish call failed: {err}"),
            Self::NoDescriptor(detail) => write!(f, "no tunnel descriptor: {detail}"),
        }
    }
}

impl std::error::Error for OpenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Config(err) => Some(err),
            Self::Tunnel(err) => Some(err),
            Self::Transport(err) => Some(err),
            Self::NoDescriptor(_) => None,
        }
    }
}

impl From<IstmoError> for OpenError {
    fn from(err: IstmoError) -> Self {
        match TunnelError::try_from_istmo(err) {
            Ok(tunnel) => Self::Tunnel(tunnel),
            Err(transport) => Self::Transport(transport),
        }
    }
}

impl TunnelClient {
    /// Validate `config`, apply it with
    /// [`Tunnel::establish`](crate::Tunnel::establish) and wrap the tunnel
    /// descriptor.
    ///
    /// Call again to apply new settings. Android then returns a new
    /// interface (switch to it, drop the old device); iOS reconfigures the
    /// same `utun`.
    pub async fn open(&self, config: TunnelConfig) -> Result<TunDevice, OpenError> {
        config.validate().map_err(OpenError::Config)?;
        let established = self.establish(config).await?;
        TunDevice::from_established(established)
    }

    /// Keep `socket` (the underlay UDP socket) out of the tunnel. Call it
    /// before the socket sends, and again for every new socket after an
    /// underlay change.
    pub async fn protect_socket(&self, socket: BorrowedFd<'_>) -> Result<(), TunnelError> {
        self.protect(socket.as_raw_fd())
            .await
            .map_err(TunnelError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owned_descriptor_is_adopted_and_closed() {
        let mut fds = [0; 2];
        // SAFETY: `pipe` writes two fresh descriptors into the array.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let device = TunDevice::from_established(Established { fd: Some(fds[0]) }).unwrap();
        assert!(device.is_owned());
        assert_eq!(device.framing(), Framing::RawIp);
        assert_eq!(device.as_raw_fd(), fds[0]);
        drop(device);
        // SAFETY: `fcntl(F_GETFD)` only queries the descriptor table.
        assert_eq!(unsafe { libc::fcntl(fds[0], libc::F_GETFD) }, -1);
        // SAFETY: the write end is still ours to close.
        unsafe { libc::close(fds[1]) };
    }

    #[test]
    fn negative_descriptor_is_rejected() {
        assert!(matches!(
            TunDevice::from_established(Established { fd: Some(-1) }),
            Err(OpenError::NoDescriptor(_))
        ));
    }
}
