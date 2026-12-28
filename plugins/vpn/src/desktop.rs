//! Desktop network primitives for a VPN client service on Linux, macOS
//! and Windows.
//!
//! The tunnel device, the interface's addresses and routes, sockets that
//! bypass a tunnel holding the default route (exit nodes), routing DNS
//! names to a resolver, the host's interfaces and addresses (the endpoints to offer peers), and watching
//! the network for changes that call for re-applying them.
//!
//! Built on those three targets whatever the cargo features (never on
//! Android or iOS). Every platform backend is chosen by `target_os` at
//! build time and, where a host can be set up in more than one way (who
//! manages DNS on Linux), detected at run time with fallbacks.
//!
//! | Primitive | Linux | macOS | Windows |
//! | --------- | ----- | ----- | ------- |
//! | [`Tun`] | `/dev/net/tun`, `IFF_VNET_HDR` offloads (TSO4/6, USO4/6, checksum), multi-queue | `utun` kernel control | Wintun (`wintun.dll`) ring buffers |
//! | [`LinkSetup`] | rtnetlink | `ioctl` (`SIOCAIFADDR`, `SIOCAIFADDR_IN6`), routing socket | IP Helper |
//! | [`SocketBypass`] | `SO_MARK`, policy routing rules and a table of its own | `IP_BOUND_IF` / `IPV6_BOUND_IF` | `IP_UNICAST_IF` / `IPV6_UNICAST_IF` |
//! | [`RouteGuard`] | policy routing rules by destination and a table of its own | more specific routes | more specific routes |
//! | [`Forwarding`] | sysctls, nftables or iptables (NAT and guards) | sysctls, `pf` anchor | interface forwarding, Windows NAT |
//! | [`SystemDns`] | systemd-resolved, `NetworkManager`, resolvconf (openresolv / Debian), static `/etc/resolv.conf` | `/etc/resolver/<domain>`, `SystemConfiguration` dynamic store | NRPT, interface name servers |
//! | [`NetworkInterfaces`] | rtnetlink `RTM_GETLINK` / `RTM_GETADDR` dumps | `getifaddrs`, `SIOCGIFAFLAG_IN6`, `SIOCGIFMEDIA` | `GetAdaptersAddresses` |
//! | [`NetworkMonitor`] | rtnetlink multicast | `PF_ROUTE` socket | IP Helper change notifications |
//! | [`HostSecurity`] | dm-crypt, ZFS, nftables or iptables, logind and the session's bus | `FileVault`, application firewall, `sysadminctl`, Software Update | `BitLocker`, Windows Firewall, sign-in settings, installed updates |
//!
//! The I/O is executor-agnostic: tunnel queues wait on `async-io`'s
//! reactor by default (any executor, tokio included, can poll them), and
//! D-Bus connections that outlive a call run on a thread of their own,
//! whatever awaits their answers. `async-io`'s reactor runs on
//! its own thread, so each wakeup crosses threads; for the data plane,
//! wait on the application's own reactor instead: the `tokio` feature's
//! `TokioTunQueue`, or any reactor through the descriptor and the
//! non-blocking `try_recv` / `try_send` (see [`TunQueue`]).
//!
//! Configuration that outlives the process (routes, a rewritten
//! `/etc/resolv.conf`, resolver files, NRPT rules) is recorded in a
//! [`Journal`] before it is applied, so a service that crashed undoes it
//! on its next start with [`LinkSetup::recover`] / [`SystemDns::recover`].
//!
//! # Privileges
//!
//! * Linux: `CAP_NET_ADMIN` (TUN, addresses, routes, socket bypass rules
//!   and marks); DNS needs the rights
//!   polkit grants the service's user for resolved / `NetworkManager`
//!   (root has them) or write access to `/etc/resolv.conf`.
//! * macOS: root (`utun`, routing socket, `/etc/resolver`, the dynamic
//!   store).
//! * Windows: an administrator or `LocalSystem` (Wintun adapter, IP
//!   Helper, `HKLM`).
//!
//! # Example
//!
//! ```no_run
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! use istmo_vpn::desktop::{
//!     DnsRouting, Journal, LinkConfig, LinkSetup, SystemDns, Tun, TunConfig,
//! };
//!
//! let tun = Tun::create(&TunConfig::default().name("acme%d").mtu(1280))?;
//! let link = LinkSetup::apply(
//!     tun.interface(),
//!     &LinkConfig::default()
//!         .address("100.64.0.7/32".parse()?)
//!         .address("fd7a:115c::7/128".parse()?)
//!         .route("100.64.0.0/10".parse()?),
//!     Journal::in_state_dir("link"),
//! )
//! .await?;
//! let dns = SystemDns::apply(
//!     tun.interface(),
//!     &DnsRouting::new("100.100.100.100:53".parse()?).domain("acme.internal"),
//!     Journal::in_state_dir("dns"),
//! )
//! .await?;
//!
//! let (_interface, queues) = tun.into_parts();
//! let (mut reader, writer) = queues.into_iter().next().expect("one queue").split();
//! let mut frame = vec![0u8; 65_535 + 10];
//! let len = reader.recv(&mut frame).await?;
//! writer.send(&frame[..len]).await?;
//!
//! dns.revert().await?;
//! link.cleanup().await?;
//! # Ok(())
//! # }
//! ```

mod bypass;
mod dns;
mod forward;
mod guard;
mod interfaces;
mod journal;
mod link;
mod monitor;
mod security;
mod tun;

use std::fmt;

// Built on every target at the crate root; kept here at their first path.
pub use crate::packet;
pub use crate::{IpPrefix, PrefixError};

pub use bypass::{BypassChange, SocketBypass, SocketBypassConfig};
pub use dns::{
    DnsBackend, DnsError, DnsRouting, DnsWatcher, Enforcement, SplitFallback, SystemDns,
};
pub use forward::{Forwarding, ForwardingBackend, ForwardingConfig, ForwardingError};
pub use guard::{RouteGuard, RouteGuardConfig};
pub use interfaces::{
    AddressScope, CandidateFilter, EndpointCandidate, InterfaceAddress, InterfacesError,
    NetworkInterface, NetworkInterfaces,
};
pub use journal::Journal;
pub use link::{BypassRoute, Gateway, LinkConfig, LinkError, LinkSetup, Recovered};
pub use monitor::NetworkMonitor;
pub use security::HostSecurity;
pub use tun::{
    DEFAULT_MTU, FrameFormat, Offloads, QueueDiscipline, Tun, TunConfig, TunError, TunQueue,
    TunReader, TunWriter,
};
#[cfg(feature = "tokio")]
pub use tun::{TokioTunQueue, TokioTunReader, TokioTunWriter};

/// A network interface as the OS names and numbers it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Interface {
    name: String,
    index: u32,
    #[cfg(target_os = "windows")]
    luid: u64,
}

impl Interface {
    /// Looks the interface up by name (the adapter alias on Windows).
    ///
    /// # Errors
    ///
    /// [`std::io::ErrorKind::NotFound`] when no interface has that name.
    pub fn by_name(name: &str) -> std::io::Result<Self> {
        tun::lookup_interface(name)
    }

    /// Looks the interface up by index.
    ///
    /// # Errors
    ///
    /// [`std::io::ErrorKind::NotFound`] when no interface has that index.
    pub fn by_index(index: u32) -> std::io::Result<Self> {
        tun::interface_by_index(index)
    }

    #[cfg(test)]
    pub(crate) fn for_test(name: &str, index: u32) -> Self {
        Self {
            name: name.to_owned(),
            index,
            #[cfg(target_os = "windows")]
            luid: 0,
        }
    }

    /// Interface name (`tun0`, `utun4`, the Wintun adapter's alias).
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Interface index.
    #[must_use]
    pub const fn index(&self) -> u32 {
        self.index
    }

    /// The interface's `NET_LUID`.
    #[cfg(target_os = "windows")]
    #[must_use]
    pub const fn luid(&self) -> u64 {
        self.luid
    }
}

impl fmt::Display for Interface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (#{})", self.name, self.index)
    }
}
