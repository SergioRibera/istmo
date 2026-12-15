//! Desktop network primitives for a VPN client service on Linux, macOS
//! and Windows.
//!
//! The tunnel device, the interface's addresses and routes (with bypass
//! routes for exit nodes), routing DNS names to a resolver, the host's
//! interfaces and addresses (the endpoints to offer peers), and watching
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
//! | [`Forwarding`] | sysctls, nftables or iptables (NAT and guards) | sysctls, `pf` anchor | interface forwarding, Windows NAT |
//! | [`SystemDns`] | systemd-resolved, `NetworkManager`, resolvconf (openresolv / Debian), static `/etc/resolv.conf` | `/etc/resolver/<domain>`, `SystemConfiguration` dynamic store | NRPT, interface name servers |
//! | [`NetworkInterfaces`] | rtnetlink `RTM_GETLINK` / `RTM_GETADDR` dumps | `getifaddrs`, `SIOCGIFAFLAG_IN6`, `SIOCGIFMEDIA` | `GetAdaptersAddresses` |
//! | [`NetworkMonitor`] | rtnetlink multicast | `PF_ROUTE` socket | IP Helper change notifications |
//!
//! The I/O is executor-agnostic: tunnel queues wait on `async-io`'s
//! reactor by default (any executor, tokio included, can poll them), and
//! D-Bus calls run on `zbus` with `async-io`. `async-io`'s reactor runs on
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
//! * Linux: `CAP_NET_ADMIN` (TUN, addresses, routes); DNS needs the rights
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

mod dns;
mod forward;
mod interfaces;
mod journal;
mod link;
mod monitor;
pub mod packet;
mod tun;

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

pub use dns::{
    DnsBackend, DnsError, DnsRouting, DnsWatcher, Enforcement, SplitFallback, SystemDns,
};
pub use forward::{Forwarding, ForwardingBackend, ForwardingConfig, ForwardingError};
pub use interfaces::{
    AddressScope, CandidateFilter, EndpointCandidate, InterfaceAddress, InterfacesError,
    NetworkInterface, NetworkInterfaces,
};
pub use journal::Journal;
pub use link::{BypassRoute, Gateway, LinkConfig, LinkError, LinkSetup, Recovered};
pub use monitor::NetworkMonitor;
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

/// An address with a prefix length: an interface address
/// (`100.64.0.7/32`) or a route destination (`100.64.0.0/10`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IpPrefix {
    addr: IpAddr,
    len: u8,
}

impl IpPrefix {
    /// `addr/len`.
    ///
    /// # Errors
    ///
    /// [`PrefixError::TooLong`] when `len` exceeds 32 (IPv4) or 128 (IPv6).
    pub const fn new(addr: IpAddr, len: u8) -> Result<Self, PrefixError> {
        let max = match addr {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        if len > max {
            return Err(PrefixError::TooLong { addr, len });
        }
        Ok(Self { addr, len })
    }

    /// `addr/32` or `addr/128`.
    #[must_use]
    pub const fn host(addr: IpAddr) -> Self {
        let len = match addr {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        Self { addr, len }
    }

    /// The address as given.
    #[must_use]
    pub const fn addr(&self) -> IpAddr {
        self.addr
    }

    /// Prefix length.
    #[must_use]
    pub const fn prefix_len(&self) -> u8 {
        self.len
    }

    /// Whether the prefix covers every address of its family (`/0`).
    #[must_use]
    pub const fn is_default(&self) -> bool {
        self.len == 0
    }

    /// Whether this is an IPv6 prefix.
    #[must_use]
    pub const fn is_ipv6(&self) -> bool {
        self.addr.is_ipv6()
    }

    /// The address with the host bits cleared (`100.64.0.7/10` →
    /// `100.64.0.0`).
    #[must_use]
    pub fn network(&self) -> IpAddr {
        match self.addr {
            IpAddr::V4(v4) => {
                let mask = u32::MAX.checked_shl(32 - u32::from(self.len)).unwrap_or(0);
                IpAddr::V4(Ipv4Addr::from(u32::from(v4) & mask))
            }
            IpAddr::V6(v6) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.len))
                    .unwrap_or(0);
                IpAddr::V6(Ipv6Addr::from(u128::from(v6) & mask))
            }
        }
    }

    /// The prefix with the host bits cleared.
    #[must_use]
    pub fn truncated(&self) -> Self {
        Self {
            addr: self.network(),
            len: self.len,
        }
    }

    /// The netmask of an IPv4 prefix or the prefix mask of an IPv6 one, as
    /// an address of the same family.
    #[must_use]
    pub fn mask(&self) -> IpAddr {
        match self.addr {
            IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::from(
                u32::MAX.checked_shl(32 - u32::from(self.len)).unwrap_or(0),
            )),
            IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::from(
                u128::MAX
                    .checked_shl(128 - u32::from(self.len))
                    .unwrap_or(0),
            )),
        }
    }
}

impl From<IpAddr> for IpPrefix {
    fn from(addr: IpAddr) -> Self {
        Self::host(addr)
    }
}

impl FromStr for IpPrefix {
    type Err = PrefixError;

    /// `"10.0.0.0/8"`, `"fd7a::1/128"`; a bare address is a host prefix.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = || PrefixError::Invalid(s.to_owned());
        let (addr, len) = match s.split_once('/') {
            Some((addr, len)) => (addr, Some(len)),
            None => (s, None),
        };
        let addr: IpAddr = addr.parse().map_err(|_| invalid())?;
        match len {
            Some(len) => Self::new(addr, len.parse().map_err(|_| invalid())?),
            None => Ok(Self::host(addr)),
        }
    }
}

impl fmt::Display for IpPrefix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.addr, self.len)
    }
}

/// Why an [`IpPrefix`] could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrefixError {
    /// Not `address[/length]`.
    Invalid(String),
    /// The length exceeds the family's bits.
    TooLong {
        /// The address.
        addr: IpAddr,
        /// The length asked for.
        len: u8,
    },
}

impl fmt::Display for PrefixError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(text) => write!(f, "invalid prefix {text:?}"),
            Self::TooLong { addr, len } => write!(f, "prefix length {len} too long for {addr}"),
        }
    }
}

impl std::error::Error for PrefixError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_parse_mask_and_truncate() {
        let p: IpPrefix = "100.64.3.9/10".parse().unwrap();
        assert_eq!(p.network(), "100.64.0.0".parse::<IpAddr>().unwrap());
        assert_eq!(p.mask(), "255.192.0.0".parse::<IpAddr>().unwrap());
        assert_eq!(p.truncated().to_string(), "100.64.0.0/10");
        let v6: IpPrefix = "fd7a:115c:a1e0::7".parse().unwrap();
        assert_eq!(v6.prefix_len(), 128);
        assert_eq!(v6.network(), v6.addr());
        let all: IpPrefix = "::/0".parse().unwrap();
        assert!(all.is_default());
        assert_eq!(all.mask(), "::".parse::<IpAddr>().unwrap());
        assert!(matches!(
            "10.0.0.0/33".parse::<IpPrefix>(),
            Err(PrefixError::TooLong { len: 33, .. })
        ));
        assert!(matches!(
            "nope/3".parse::<IpPrefix>(),
            Err(PrefixError::Invalid(_))
        ));
    }
}
