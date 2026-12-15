//! Watching the host's network for changes that call for re-applying
//! routes or DNS: links going up or down, addresses and routes (the
//! default gateway) changing.
//!
//! | OS | Source |
//! | -- | ------ |
//! | Linux | rtnetlink multicast groups (links, IPv4/IPv6 addresses and routes) |
//! | macOS | a `PF_ROUTE` socket (every routing, interface and address message) |
//! | Windows | `NotifyRouteChange2`, `NotifyIpInterfaceChange`, `NotifyUnicastIpAddressChange` |
//!
//! Changes this process makes are reported too: callers re-check and
//! re-apply idempotently ([`SocketBypass::refresh`] and
//! [`LinkSetup::refresh_bypass`] report whether something moved), so a
//! change they cause ends after one quiet round.
//!
//! The notification carries no detail: re-read what matters, such as a
//! new [`NetworkInterfaces`] snapshot for the addresses to offer peers.
//!
//! [`LinkSetup::refresh_bypass`]: super::LinkSetup::refresh_bypass
//! [`SocketBypass::refresh`]: super::SocketBypass::refresh
//! [`NetworkInterfaces`]: super::NetworkInterfaces

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use std::fmt;
use std::io;

#[cfg(target_os = "linux")]
use linux as imp;
#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(target_os = "windows")]
use windows as imp;

/// A stream of "the network changed" notifications.
///
/// ```no_run
/// # async fn run(mut bypass: istmo_vpn::desktop::SocketBypass, socket: std::net::UdpSocket) -> Result<(), Box<dyn std::error::Error>> {
/// use istmo_vpn::desktop::{BypassChange, NetworkMonitor};
///
/// let mut monitor = NetworkMonitor::new()?;
/// loop {
///     monitor.changed().await?;
///     if bypass.refresh().await? == BypassChange::ReapplySockets {
///         // The default route left through another interface (macOS,
///         // Windows): bind the underlay sockets to it.
///         bypass.apply(&socket)?;
///     }
///     // Addresses may have come or gone: list them again.
///     let interfaces = istmo_vpn::desktop::NetworkInterfaces::snapshot()?;
///     let candidates = interfaces.endpoint_candidates(Default::default());
///     # let _ = candidates;
/// }
/// # }
/// ```
pub struct NetworkMonitor {
    inner: imp::Monitor,
}

impl fmt::Debug for NetworkMonitor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NetworkMonitor").finish_non_exhaustive()
    }
}

impl NetworkMonitor {
    /// Subscribes to the OS's network change notifications.
    ///
    /// # Errors
    ///
    /// The subscription was refused.
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            inner: imp::Monitor::new()?,
        })
    }

    /// Waits for the next change. A burst of notifications (one route
    /// change is several kernel messages) is reported once.
    ///
    /// # Errors
    ///
    /// The subscription failed.
    pub async fn changed(&mut self) -> io::Result<()> {
        self.inner.changed().await
    }
}
