//! Keeping the local network from taking traffic out of a tunnel that
//! holds the default route.
//!
//! The tunnel's `/1` routes win over the system's default route, but lose
//! to anything more specific, and the local network chooses what that is:
//! a hostile access point can hand out an address in `203.0.113.0/24`, or
//! push routes over DHCP, and traffic to the real `203.0.113.0/24` then
//! leaves in the clear through it. [`RouteGuard`] decides by destination
//! instead: the tunnel's own prefixes go into the tunnel, the ranges the
//! configuration lists may use the local network's routes, and every other
//! destination goes into the tunnel whatever routes the host has.
//!
//! | OS | How | Limits |
//! | -- | --- | ------ |
//! | Linux | policy rules ahead of the main table and a table whose default route is the tunnel | none by destination: it does not depend on the host's routes |
//! | macOS, Windows | each physical route outside the listed ranges is covered by its two more specific halves through the tunnel | applied after the route appears ([`RouteGuard::refresh`]); on macOS single-address routes are not covered |
//!
//! It is opt-in: a tunnel without one keeps the plain longest-prefix
//! behavior.
//!
//! Sockets bound to a physical interface, and those of a
//! [`SocketBypass`](super::SocketBypass), are not affected.

#[cfg(any(not(target_os = "linux"), test))]
mod cover;
#[cfg(not(target_os = "linux"))]
use cover as imp;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as imp;

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::journal::Entries;
use super::link::LinkError;
use super::{Interface, IpPrefix, Journal};

const JOURNAL_HEADER: &str = "istmo-vpn route-guard v1";

/// Highest rule priority a guard may start at: its three priorities must
/// come before the main table's rule (32766).
const MAX_PRIORITY: u32 = 32_763;

/// The ranges no public destination is in: RFC 1918, IPv4 link-local and
/// IPv6 unique local addresses.
const PRIVATE: [(IpAddr, u8); 5] = [
    (IpAddr::V4(Ipv4Addr::new(10, 0, 0, 0)), 8),
    (IpAddr::V4(Ipv4Addr::new(172, 16, 0, 0)), 12),
    (IpAddr::V4(Ipv4Addr::new(192, 168, 0, 0)), 16),
    (IpAddr::V4(Ipv4Addr::new(169, 254, 0, 0)), 16),
    (IpAddr::V6(Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0)), 7),
];

/// IPv6 link-local addresses only exist on their link; neighbor and
/// router discovery need them there.
const LINK_LOCAL: (IpAddr, u8) = (IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0)), 10);

/// What a [`RouteGuard`] sends where.
///
/// ```
/// use istmo_vpn::desktop::RouteGuardConfig;
///
/// let config = RouteGuardConfig::default()
///     .tunnel("100.64.0.0/10".parse().unwrap())
///     .private_direct();
/// assert!(config.is_direct("192.168.1.20".parse().unwrap()));
/// assert!(!config.is_direct("203.0.113.9".parse().unwrap()));
/// assert!(!config.is_direct("100.64.0.9".parse().unwrap()));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteGuardConfig {
    tunnel: BTreeSet<IpPrefix>,
    direct: BTreeSet<IpPrefix>,
    table: u32,
    priority: u32,
}

impl Default for RouteGuardConfig {
    /// Everything into the tunnel (IPv6 link-local aside); on Linux table
    /// `26996` and rules from priority 5110, after those of a default
    /// [`SocketBypassConfig`](super::SocketBypassConfig).
    fn default() -> Self {
        Self {
            tunnel: BTreeSet::new(),
            direct: prefixes([LINK_LOCAL]).collect(),
            table: 0x6974,
            priority: 5110,
        }
    }
}

/// The prefixes of a constant list (every length fits its family).
fn prefixes<const N: usize>(list: [(IpAddr, u8); N]) -> impl Iterator<Item = IpPrefix> {
    list.into_iter()
        .filter_map(|(addr, len)| IpPrefix::new(addr, len).ok())
}

impl RouteGuardConfig {
    /// A prefix of the tunnel's own: it goes into the tunnel even where a
    /// range the local network may take includes it.
    #[must_use]
    pub fn tunnel(mut self, prefix: IpPrefix) -> Self {
        self.tunnel.insert(prefix.truncated());
        self
    }

    /// A range the local network's routes may take. A destination in it
    /// that no such route covers still follows the tunnel's default route.
    #[must_use]
    pub fn direct(mut self, range: IpPrefix) -> Self {
        self.direct.insert(range.truncated());
        self
    }

    /// Lets the local network's routes take the private ranges
    /// (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`
    /// and `fc00::/7`), where no public destination is: printers, routers
    /// and file servers stay reachable.
    #[must_use]
    pub fn private_direct(self) -> Self {
        prefixes(PRIVATE).fold(self, Self::direct)
    }

    /// Linux: the routing table that holds the tunnel's default routes.
    /// The guard owns it: [`RouteGuard::recover`] empties it. Not 0, 253,
    /// 254 or 255 (the kernel's own tables), nor the one of a
    /// [`SocketBypass`](super::SocketBypass).
    #[must_use]
    pub const fn table(mut self, table: u32) -> Self {
        self.table = table;
        self
    }

    /// Linux: priority of the guard's first rules (it takes the next two
    /// too): below 32764, and after the three of a
    /// [`SocketBypass`](super::SocketBypass).
    #[must_use]
    pub const fn priority(mut self, priority: u32) -> Self {
        self.priority = priority;
        self
    }

    /// The routing table.
    #[must_use]
    pub const fn routing_table(&self) -> u32 {
        self.table
    }

    /// The first rules' priority.
    #[must_use]
    pub const fn rule_priority(&self) -> u32 {
        self.priority
    }

    /// Whether the local network's routes may take `destination`.
    #[must_use]
    pub fn is_direct(&self, destination: IpAddr) -> bool {
        let covers = |set: &BTreeSet<IpPrefix>| set.iter().any(|p| p.contains(destination));
        covers(&self.direct) && !covers(&self.tunnel)
    }

    const fn validate(&self) -> Result<(), LinkError> {
        if matches!(self.table, 0 | 253..=255) {
            return Err(LinkError::Config {
                reason: "the routing table must not be 0, 253, 254 or 255",
            });
        }
        if self.priority > MAX_PRIORITY {
            return Err(LinkError::Config {
                reason: "the rules must come before the main table (priority below 32764)",
            });
        }
        Ok(())
    }

    /// The configuration that has what either of the two has: what an
    /// interrupted change from one to the other may have left.
    fn union(&self, other: &Self) -> Self {
        Self {
            tunnel: self.tunnel.union(&other.tunnel).copied().collect(),
            direct: self.direct.union(&other.direct).copied().collect(),
            ..*self
        }
    }

    fn render(&self) -> String {
        let mut text = format!("{JOURNAL_HEADER}\n");
        let _ = writeln!(text, "config {} {}", self.table, self.priority);
        for (key, set) in [("tunnel", &self.tunnel), ("direct", &self.direct)] {
            for prefix in set {
                let _ = writeln!(text, "{key} {prefix}");
            }
        }
        text
    }

    /// The configuration of a journal; `None` when it is not one or names
    /// no valid table and priority. Damaged prefixes are skipped, so
    /// whatever is still readable is undone.
    fn parse(text: &str) -> Option<Self> {
        let mut config = Self {
            direct: BTreeSet::new(),
            ..Self::default()
        };
        let mut named = false;
        for (key, value) in Entries::parse(text, JOURNAL_HEADER)? {
            match key {
                "config" => {
                    let (table, priority) = value.split_once(' ')?;
                    config.table = table.parse().ok()?;
                    config.priority = priority.parse().ok()?;
                    named = true;
                }
                "tunnel" => config.tunnel.extend(value.parse::<IpPrefix>()),
                "direct" => config.direct.extend(value.parse::<IpPrefix>()),
                _ => {}
            }
        }
        (named && config.validate().is_ok()).then_some(config)
    }
}

/// Keeps every destination but the ones its configuration lists in the
/// tunnel, whatever routes the local network gave the host.
///
/// Create it after the tunnel's [`LinkSetup`](super::LinkSetup) has the
/// default routes and its [`SocketBypass`](super::SocketBypass) runs, call
/// [`RouteGuard::refresh`] whenever
/// [`NetworkMonitor`](super::NetworkMonitor) reports a change, and
/// [`RouteGuard::cleanup`] before the default routes leave the tunnel.
///
/// ```no_run
/// # async fn run(tunnel: istmo_vpn::desktop::Interface) -> Result<(), Box<dyn std::error::Error>> {
/// use istmo_vpn::desktop::{Journal, RouteGuard, RouteGuardConfig};
///
/// let config = RouteGuardConfig::default().private_direct();
/// let mut guard =
///     RouteGuard::new(&tunnel, config.clone(), Journal::in_state_dir("route-guard")).await?;
/// // The person turned access to the local network off.
/// guard.update(RouteGuardConfig::default()).await?;
/// guard.cleanup().await?;
/// # Ok(())
/// # }
/// ```
///
/// # Privileges
///
/// Those of [`LinkSetup`](super::LinkSetup).
///
/// # Linux reverse path filtering
///
/// Replies to bypassing sockets from an address the local network claims
/// need a loose filter like every other reply does; see
/// [`SocketBypass`](super::SocketBypass).
#[derive(Debug)]
pub struct RouteGuard {
    config: RouteGuardConfig,
    journal: Journal,
    inner: imp::Guard,
}

#[expect(
    clippy::unused_async,
    reason = "async like every desktop primitive; the kernel answers inline today"
)]
impl RouteGuard {
    /// Starts guarding the routes of `tunnel`, after undoing whatever a
    /// previous run left in `journal`.
    ///
    /// # Errors
    ///
    /// [`LinkError::Config`] for an invalid `config`, [`LinkError::Os`]
    /// when a rule or route is refused, [`LinkError::Journal`]. What was
    /// installed before the failure is removed again.
    pub async fn new(
        tunnel: &Interface,
        config: RouteGuardConfig,
        journal: Journal,
    ) -> Result<Self, LinkError> {
        config.validate()?;
        if let Err(error) = Self::recover(&journal).await {
            tracing::warn!(%error, "cannot undo the previous run's route guard");
        }
        journal
            .write(&config.render())
            .map_err(|source| LinkError::journal(&journal, source))?;
        let mut guard = Self {
            inner: imp::Guard::open(tunnel)?,
            config,
            journal,
        };
        if let Err(error) = guard.inner.install(&guard.config) {
            if let Err(undo) = guard.cleanup().await {
                tracing::warn!(error = %undo, "cannot undo a partly installed route guard");
            }
            return Err(error);
        }
        tracing::info!(tunnel = %tunnel, "route guard installed");
        Ok(guard)
    }

    /// What it sends where.
    #[must_use]
    pub const fn config(&self) -> &RouteGuardConfig {
        &self.config
    }

    /// Changes the prefixes in place; every destination that is in the
    /// tunnel before and after stays there meanwhile.
    ///
    /// # Errors
    ///
    /// [`LinkError::Config`] when `config` names another table or
    /// priority, and like [`RouteGuard::new`]; the guard then holds a mix
    /// of both, and [`RouteGuard::cleanup`] removes all of it.
    pub async fn update(&mut self, config: RouteGuardConfig) -> Result<(), LinkError> {
        if config == self.config {
            return Ok(());
        }
        if (config.table, config.priority) != (self.config.table, self.config.priority) {
            return Err(LinkError::Config {
                reason: "a running guard keeps its table and priority",
            });
        }
        let both = config.union(&self.config);
        let old = std::mem::replace(&mut self.config, both);
        self.save()?;
        self.inner.change(&old, &config)?;
        self.config = config;
        self.save()
    }

    /// Follows the host's routes after the network changed; whether
    /// anything did. On Linux there is nothing to follow.
    ///
    /// # Errors
    ///
    /// [`LinkError`] when the routing table cannot be read or a route is
    /// refused.
    pub async fn refresh(&mut self) -> Result<bool, LinkError> {
        self.inner.refresh(&self.config)
    }

    /// Removes what it installed, then the journal.
    ///
    /// # Errors
    ///
    /// The first removal that failed; the journal is then kept for
    /// [`RouteGuard::recover`].
    pub async fn cleanup(mut self) -> Result<(), LinkError> {
        self.inner.uninstall(&self.config)?;
        Self::remove_journal(&self.journal)
    }

    /// Undoes what the run that wrote `journal` left (Linux: its rules and
    /// every route of its table; elsewhere the routes went with the
    /// tunnel's interface), then removes the journal. Nothing to do
    /// without a journal.
    ///
    /// # Errors
    ///
    /// [`LinkError`] when the journal cannot be read or removed, or a
    /// removal failed (the journal is then kept).
    pub async fn recover(journal: &Journal) -> Result<(), LinkError> {
        let Some(text) = journal
            .read()
            .map_err(|source| LinkError::journal(journal, source))?
        else {
            return Ok(());
        };
        if let Some(config) = RouteGuardConfig::parse(&text) {
            imp::Guard::recover(&config)?;
        }
        Self::remove_journal(journal)
    }

    fn save(&self) -> Result<(), LinkError> {
        self.journal
            .write(&self.config.render())
            .map_err(|source| LinkError::journal(&self.journal, source))
    }

    fn remove_journal(journal: &Journal) -> Result<(), LinkError> {
        journal
            .remove()
            .map_err(|source| LinkError::journal(journal, source))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefix(text: &str) -> IpPrefix {
        text.parse().unwrap()
    }

    #[test]
    fn only_private_ranges_outside_the_tunnel_are_direct() {
        let config = RouteGuardConfig::default()
            .tunnel(prefix("fd00:1:2::/48"))
            .private_direct();
        for direct in [
            "10.1.2.3",
            "172.31.0.1",
            "192.168.0.1",
            "169.254.1.1",
            "fd99::1",
            "fe80::1",
        ] {
            assert!(config.is_direct(direct.parse().unwrap()), "{direct}");
        }
        for tunneled in [
            "172.32.0.1",
            "203.0.113.1",
            "100.64.0.1",
            "2001:db8::1",
            "fd00:1:2::9",
        ] {
            assert!(!config.is_direct(tunneled.parse().unwrap()), "{tunneled}");
        }
        let closed = RouteGuardConfig::default();
        assert!(!closed.is_direct("192.168.0.1".parse().unwrap()));
        assert!(closed.is_direct("fe80::1".parse().unwrap()));
    }

    #[test]
    fn config_validates_and_roundtrips_through_the_journal() {
        let config = RouteGuardConfig::default()
            .table(1000)
            .priority(200)
            .tunnel(prefix("100.64.0.9/10"))
            .private_direct();
        let text = config.render();
        assert!(text.contains("tunnel 100.64.0.0/10\n"), "{text}");
        assert_eq!(RouteGuardConfig::parse(&text), Some(config.clone()));
        let damaged = text.replace("tunnel 100.64.0.0/10", "tunnel nonsense");
        assert_eq!(
            RouteGuardConfig::parse(&damaged),
            Some(RouteGuardConfig {
                tunnel: BTreeSet::new(),
                ..config
            })
        );
        for refused in [
            "other v9\nconfig 1000 200\n".to_owned(),
            format!("{JOURNAL_HEADER}\ndirect 10.0.0.0/8\n"),
            format!("{JOURNAL_HEADER}\nconfig 254 200\n"),
            format!("{JOURNAL_HEADER}\nconfig 1000 32764\n"),
        ] {
            assert_eq!(RouteGuardConfig::parse(&refused), None, "{refused}");
        }
    }
}
