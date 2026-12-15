//! The tunnel interface as Rust holds it, and the [`TunnelClient`]
//! helpers that produce it.

#[cfg(feature = "tokio")]
mod on_tokio;
mod packet_flow;
mod packet_io;
mod protect;
#[cfg(any(target_os = "ios", target_os = "macos", target_os = "tvos"))]
mod utun;

use std::fmt;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};

use istmo_core::IstmoError;

use crate::{TunnelClient, TunnelConfig, TunnelError};

#[cfg(feature = "tokio")]
pub use on_tokio::TokioTunDevice;
pub use protect::{ProtectError, ProtectHandle};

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

/// Where an iOS tunnel's packets come from. Android always hands over
/// the interface descriptor and ignores this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PacketPath {
    /// The provider's `utun` descriptor when it can be found, otherwise
    /// [`PacketPath::PacketFlow`].
    #[default]
    Auto,
    /// Only the `utun` descriptor: [`OpenError::NoDescriptor`] without it.
    Descriptor,
    /// Always the documented `NEPacketTunnelFlow`, bridged through a
    /// datagram socket pair. One copy per packet more than the
    /// descriptor, but public API.
    PacketFlow,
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
/// iOS could hide or change the socket. [`TunnelClient::open`] then falls
/// back to `packetFlow` ([`PacketPath::Auto`]): the device is one end of a
/// datagram socket pair the provider pumps, owned, one bare IP packet per
/// datagram ([`Framing::RawIp`]).
///
/// [`TunDevice::try_recv`] and [`TunDevice::try_send`] move bare IP
/// packets whatever the [`Framing`]; with the `tokio` feature,
#[cfg_attr(feature = "tokio", doc = "[`TokioTunDevice`]")]
#[cfg_attr(not(feature = "tokio"), doc = "`TokioTunDevice`")]
/// waits for them on the application's runtime. Any other reactor can
/// poll the descriptor (`AsFd`) and call them.
#[derive(Debug)]
pub struct TunDevice {
    fd: Fd,
    framing: Framing,
    packet_flow: bool,
}

impl TunDevice {
    /// How packets on this device are framed.
    #[must_use]
    pub const fn framing(&self) -> Framing {
        self.framing
    }

    /// Whether dropping the device closes the descriptor (Android, and
    /// the iOS `packetFlow` bridge).
    #[must_use]
    pub const fn is_owned(&self) -> bool {
        matches!(self.fd, Fd::Owned(_))
    }

    /// Whether packets go through the iOS `packetFlow` bridge rather than
    /// an interface descriptor.
    #[must_use]
    pub const fn uses_packet_flow(&self) -> bool {
        self.packet_flow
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

    /// The interface descriptor `Tunnel::establish` handed over
    /// (Android).
    fn adopt(raw: RawFd) -> Result<Self, OpenError> {
        if raw < 0 {
            return Err(OpenError::NoDescriptor(format!(
                "establish returned descriptor {raw}"
            )));
        }
        // SAFETY: `Tunnel::establish` hands over a descriptor detached
        // from its `ParcelFileDescriptor`: nothing else owns or closes it,
        // so adopting it here is the single ownership transfer.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        Ok(Self {
            fd: Fd::Owned(fd),
            framing: Framing::RawIp,
            packet_flow: false,
        })
    }

    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "tvos"))]
    fn provider_utun() -> Option<Self> {
        utun::find_provider_utun().map(|raw| Self {
            fd: Fd::Borrowed(raw),
            framing: Framing::AfPrefixed,
            packet_flow: false,
        })
    }

    #[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "tvos")))]
    const fn provider_utun() -> Option<Self> {
        None
    }

    /// A device over any owned descriptor, for tests over socket pairs.
    #[cfg(test)]
    pub(crate) const fn from_owned(fd: OwnedFd, framing: Framing) -> Self {
        Self {
            fd: Fd::Owned(fd),
            framing,
            packet_flow: false,
        }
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
    /// Settings applied, but no tunnel descriptor was found and
    /// [`PacketPath::Descriptor`] ruled out the `packetFlow` bridge.
    NoDescriptor(String),
    /// The `packetFlow` bridge's socket pair could not be created.
    PacketFlow(std::io::Error),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(err) => write!(f, "invalid tunnel configuration: {err}"),
            Self::Tunnel(err) => write!(f, "establishing the tunnel failed: {err}"),
            Self::Transport(err) => write!(f, "establish call failed: {err}"),
            Self::NoDescriptor(detail) => write!(f, "no tunnel descriptor: {detail}"),
            Self::PacketFlow(err) => write!(f, "packet flow socket pair failed: {err}"),
        }
    }
}

impl std::error::Error for OpenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Config(err) => Some(err),
            Self::Tunnel(err) => Some(err),
            Self::Transport(err) => Some(err),
            Self::PacketFlow(err) => Some(err),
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
    /// [`Self::open_with`] and [`PacketPath::Auto`].
    pub async fn open(&self, config: TunnelConfig) -> Result<TunDevice, OpenError> {
        self.open_with(config, PacketPath::Auto).await
    }

    /// Validate `config`, apply it with
    /// [`Tunnel::establish`](crate::Tunnel::establish) and wrap the tunnel's
    /// packet path: the interface descriptor on Android; on iOS the one
    /// `path` selects.
    ///
    /// Call again to apply new settings. Android then returns a new
    /// interface (switch to it, drop the old device); iOS reconfigures the
    /// same `utun`, and a new `packetFlow` bridge replaces the old one.
    pub async fn open_with(
        &self,
        config: TunnelConfig,
        path: PacketPath,
    ) -> Result<TunDevice, OpenError> {
        config.validate().map_err(OpenError::Config)?;
        let established = self.establish(config).await?;
        if let Some(raw) = established.fd {
            return TunDevice::adopt(raw);
        }
        if path != PacketPath::PacketFlow
            && let Some(device) = TunDevice::provider_utun()
        {
            return Ok(device);
        }
        if path == PacketPath::Descriptor {
            return Err(OpenError::NoDescriptor(
                "no utun control socket in this process".into(),
            ));
        }
        self.bridge_packet_flow().await
    }

    /// One end of a socket pair for Rust, the other for the provider's
    /// `packetFlow` pump.
    async fn bridge_packet_flow(&self) -> Result<TunDevice, OpenError> {
        let (ours, theirs) = packet_flow::socket_pair().map_err(OpenError::PacketFlow)?;
        let raw = theirs.into_raw_fd();
        if let Err(err) = self.attach_packet_flow(raw).await {
            // SAFETY: the native side takes the descriptor only when it
            // answers success; on any failure it is still ours to close.
            drop(unsafe { OwnedFd::from_raw_fd(raw) });
            return Err(err.into());
        }
        Ok(TunDevice {
            fd: Fd::Owned(ours),
            framing: Framing::RawIp,
            packet_flow: true,
        })
    }

    /// Keep `socket` (the underlay UDP socket) out of the tunnel. Call it
    /// before the socket sends, and again for every new socket after an
    /// underlay change. Code that cannot await (a transport's socket
    /// hook) uses [`Self::protect_handle`] instead.
    pub async fn protect_socket(&self, socket: BorrowedFd<'_>) -> Result<(), TunnelError> {
        self.protect(socket.as_raw_fd())
            .await
            .map_err(TunnelError::from)
    }

    /// Bind `socket` to the current underlay network
    /// ([`Tunnel::bind_to_underlay`](crate::Tunnel::bind_to_underlay)).
    pub async fn bind_socket_to_underlay(&self, socket: BorrowedFd<'_>) -> Result<(), TunnelError> {
        self.bind_to_underlay(socket.as_raw_fd())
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
        let device = TunDevice::adopt(fds[0]).unwrap();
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
            TunDevice::adopt(-1),
            Err(OpenError::NoDescriptor(_))
        ));
    }
}
