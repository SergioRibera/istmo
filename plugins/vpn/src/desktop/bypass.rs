//! Keeping chosen sockets out of the tunnel whatever their destination.
//!
//! A tunnel that takes the default route must still let its own encrypted
//! datagrams reach peers over the physical network. Host routes per peer
//! endpoint ([`LinkSetup::set_bypass`](super::LinkSetup::set_bypass)) do
//! that by destination, so whoever chooses the endpoints chooses which
//! destinations leave the tunnel: a peer that reports a website's address
//! as its endpoint pulls the user's traffic to that website out of the
//! tunnel. [`SocketBypass`] exempts sockets instead: only the datagrams of
//! the sockets it was applied to leave outside the tunnel, to any
//! destination, and everything else keeps following the tunnel's routes.
//!
//! | OS | Socket | Host |
//! | -- | ------ | ---- |
//! | Linux | `SO_MARK` | rules for the mark ahead of the main table: the main table without its default and `/1` routes, then a table holding the physical default routes, then unreachable |
//! | macOS | `IP_BOUND_IF` / `IPV6_BOUND_IF` to the physical interface | nothing |
//! | Windows | `IP_UNICAST_IF` / `IPV6_UNICAST_IF` to the physical interface | nothing |

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(any(target_os = "linux", test))]
use std::fmt::Write as _;
use std::num::NonZeroU32;

#[cfg(target_os = "linux")]
use linux as imp;
#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(target_os = "windows")]
use windows as imp;

use super::journal::Entries;
use super::link::LinkError;
use super::{Gateway, Interface, Journal};

const JOURNAL_HEADER: &str = "istmo-vpn socket-bypass v1";

/// Highest rule priority a bypass may start at: its three rules must come
/// before the main table's rule (32766).
const MAX_PRIORITY: u32 = 32_763;

/// Linux policy routing of a [`SocketBypass`]: the firewall mark its
/// sockets carry, the routing table it owns and where its rules go.
/// Ignored on macOS and Windows, which bind sockets to an interface
/// instead.
///
/// ```
/// use istmo_vpn::desktop::SocketBypassConfig;
///
/// let config = SocketBypassConfig::default().priority(5300);
/// assert_eq!(config.rule_priority(), 5300);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SocketBypassConfig {
    mark: NonZeroU32,
    table: u32,
    priority: u32,
    loosen_rp_filter: bool,
}

impl Default for SocketBypassConfig {
    /// Mark `0x69737670`, table `26995` (`0x6973`), rules from priority
    /// 5100, reverse path filtering left alone.
    fn default() -> Self {
        Self {
            mark: NonZeroU32::new(0x6973_7670).unwrap_or(NonZeroU32::MIN),
            table: 0x6973,
            priority: 5100,
            loosen_rp_filter: false,
        }
    }
}

impl SocketBypassConfig {
    /// The firewall mark set on bypassing sockets, matched on all 32 bits.
    /// It must be one nothing else on the host sets.
    #[must_use]
    pub const fn mark(mut self, mark: NonZeroU32) -> Self {
        self.mark = mark;
        self
    }

    /// The routing table that holds the physical default routes. The
    /// bypass owns it: [`SocketBypass::recover`] empties it. Not 0, 253,
    /// 254 or 255 (the kernel's own tables).
    #[must_use]
    pub const fn table(mut self, table: u32) -> Self {
        self.table = table;
        self
    }

    /// Priority of the first of the three rules (the others take the next
    /// two): below 32766 so they come before the main table, and below
    /// the rules of other software that must not see the bypassing
    /// sockets' traffic first.
    #[must_use]
    pub const fn priority(mut self, priority: u32) -> Self {
        self.priority = priority;
        self
    }

    /// Linux: switch IPv4 reverse path filtering from strict to loose
    /// where strict mode would drop the replies to bypassing sockets (see
    /// [`SocketBypass`], "Linux reverse path filtering"). Off by default:
    /// the bypass never touches `rp_filter` unless asked.
    ///
    /// When on, the bypass looks at `net.ipv4.conf.all.rp_filter` and
    /// `net.ipv4.conf.<interface>.rp_filter` of each physical interface
    /// it routes through (the stricter of the two applies). Only when the
    /// result is strict (`1`) does it set the switches that are `1` to
    /// loose (`2`), recording their previous values in the journal first;
    /// a disabled (`0`) or already loose filter is left as it is.
    /// [`SocketBypass::cleanup`] and [`SocketBypass::recover`] put the
    /// recorded values back, except on a switch someone else changed
    /// meanwhile. Ignored on macOS and Windows.
    #[must_use]
    pub const fn loosen_rp_filter(mut self, loosen: bool) -> Self {
        self.loosen_rp_filter = loosen;
        self
    }

    /// Whether the bypass loosens strict reverse path filtering.
    #[must_use]
    pub const fn loosens_rp_filter(&self) -> bool {
        self.loosen_rp_filter
    }

    /// The firewall mark.
    #[must_use]
    pub const fn firewall_mark(&self) -> NonZeroU32 {
        self.mark
    }

    /// The routing table.
    #[must_use]
    pub const fn routing_table(&self) -> u32 {
        self.table
    }

    /// The first rule's priority.
    #[must_use]
    pub const fn rule_priority(&self) -> u32 {
        self.priority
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

    /// The configuration of a journal's `config` entry; `None` when
    /// damaged or invalid. Whether `rp_filter` was to be loosened is not
    /// recorded: the journal lists what was actually changed.
    fn parse(value: &str) -> Option<Self> {
        let mut parts = value.split(' ');
        let config = Self {
            mark: parts.next()?.parse().ok()?,
            table: parts.next()?.parse().ok()?,
            priority: parts.next()?.parse().ok()?,
            loosen_rp_filter: false,
        };
        config.validate().ok().map(|()| config)
    }
}

/// A reverse path filter switch (`net.ipv4.conf.<scope>.rp_filter`) a
/// Linux bypass loosened, and the value it had.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RpFilterChange {
    /// `all` or an interface name.
    scope: String,
    previous: u8,
}

impl RpFilterChange {
    /// Whether `scope` names a switch under `net.ipv4.conf` and nothing
    /// else: `all` or an interface name (at most 15 bytes, no `/`, not a
    /// dot entry, no whitespace).
    fn valid_scope(scope: &str) -> bool {
        !scope.is_empty()
            && scope.len() <= 15
            && scope != "."
            && scope != ".."
            && !scope.contains(['/', ' ', '\n', '\0'])
    }

    fn parse(value: &str) -> Option<Self> {
        let (scope, previous) = value.split_once(' ')?;
        let previous: u8 = previous.parse().ok()?;
        (Self::valid_scope(scope) && previous <= 2).then(|| Self {
            scope: scope.to_owned(),
            previous,
        })
    }
}

/// What a bypass journal records: its configuration and the `rp_filter`
/// switches it loosened.
#[derive(Debug, Default, PartialEq, Eq)]
struct Record {
    config: Option<SocketBypassConfig>,
    rp_filter: Vec<RpFilterChange>,
}

impl Record {
    #[cfg(any(target_os = "linux", test))]
    fn render(config: &SocketBypassConfig, rp_filter: &[RpFilterChange]) -> String {
        let mut text = format!("{JOURNAL_HEADER}\n");
        let _ = writeln!(
            text,
            "config {} {} {}",
            config.mark, config.table, config.priority
        );
        for change in rp_filter {
            let _ = writeln!(text, "rp-filter {} {}", change.scope, change.previous);
        }
        text
    }

    /// An unknown journal yields nothing; damaged entries are skipped, so
    /// whatever is still readable is undone.
    fn parse(text: &str) -> Self {
        let mut record = Self::default();
        let Some(entries) = Entries::parse(text, JOURNAL_HEADER) else {
            return record;
        };
        for (key, value) in entries {
            match key {
                "config" => record.config = SocketBypassConfig::parse(value),
                "rp-filter" => record.rp_filter.extend(RpFilterChange::parse(value)),
                _ => {}
            }
        }
        record
    }
}

/// What [`SocketBypass::refresh`] changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum BypassChange {
    /// Nothing the sockets depend on moved.
    Unchanged,
    /// Linux: the bypass table follows the new default gateways; marked
    /// sockets need nothing.
    Rerouted,
    /// macOS and Windows: the default route left through another
    /// interface; call [`SocketBypass::apply`] again on every bypassing
    /// socket.
    ReapplySockets,
}

/// The physical default gateways, per family.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Gateways {
    v4: Option<Gateway>,
    v6: Option<Gateway>,
}

impl Gateways {
    /// The current default gateways, ignoring the tunnel's routes.
    async fn find(tunnel: &Interface) -> Result<Self, LinkError> {
        Ok(Self {
            v4: Gateway::find(false, Some(tunnel)).await?,
            v6: Gateway::find(true, Some(tunnel)).await?,
        })
    }

    /// Interface indexes, per family.
    fn indexes(&self) -> [Option<u32>; 2] {
        [&self.v4, &self.v6].map(|gateway| gateway.as_ref().map(|g| g.interface().index()))
    }

    /// The interface an IPv4 (`ipv6 = false`) or IPv6 socket is bound to:
    /// its family's gateway, and for IPv6 the IPv4 one's when IPv6 has
    /// none (the socket may still reach IPv4-mapped peers).
    #[cfg(any(target_os = "macos", test))]
    fn index_for(&self, ipv6: bool) -> Option<u32> {
        let [v4, v6] = self.indexes();
        if ipv6 { v6.or(v4) } else { v4 }
    }

    /// Whether sockets bound to the interfaces of `self` must be bound
    /// again for `new`: a family's gateway left through another interface.
    /// A family that lost its gateway keeps its sockets where they are
    /// (nothing better to bind them to).
    fn rebind_needed(&self, new: &Self) -> bool {
        self.indexes()
            .into_iter()
            .zip(new.indexes())
            .any(|(old, new)| new.is_some() && new != old)
    }
}

/// Sockets whose traffic leaves through the physical network whatever its
/// destination, while the tunnel holds the default route.
///
/// Create it after the tunnel's [`LinkSetup`](super::LinkSetup), apply it
/// to the underlay sockets (the data plane's UDP sockets, the control
/// connection), and call [`SocketBypass::refresh`] whenever
/// [`NetworkMonitor`](super::NetworkMonitor) reports a change.
///
/// ```no_run
/// # async fn run(tunnel: istmo_vpn::desktop::Interface, socket: std::net::UdpSocket) -> Result<(), Box<dyn std::error::Error>> {
/// use istmo_vpn::desktop::{BypassChange, Journal, NetworkMonitor, SocketBypass, SocketBypassConfig};
///
/// let mut bypass = SocketBypass::new(
///     &tunnel,
///     &SocketBypassConfig::default(),
///     Journal::in_state_dir("socket-bypass"),
/// )
/// .await?;
/// bypass.apply(&socket)?;
/// let mut monitor = NetworkMonitor::new()?;
/// loop {
///     monitor.changed().await?;
///     if bypass.refresh().await? == BypassChange::ReapplySockets {
///         bypass.apply(&socket)?;
///     }
/// }
/// # }
/// ```
///
/// # Privileges
///
/// * Linux: `CAP_NET_ADMIN` for the rules and the table, and for
///   `SO_MARK` (`CAP_NET_RAW` also allows the mark).
/// * macOS and Windows: none beyond owning the socket.
///
/// # Linux reverse path filtering
///
/// Replies come back on the physical interface from addresses the main
/// table routes into the tunnel. With strict reverse path filtering
/// (`net.ipv4.conf.<interface>.rp_filter = 1`, the stricter of `all` and
/// the interface applies) the kernel drops them; loose mode (`2`), the
/// default of systemd-based distributions, accepts them. IPv6 has no such
/// filter. [`SocketBypassConfig::loosen_rp_filter`] switches a strict
/// filter to loose for the bypass's lifetime, journaled and restored.
#[derive(Debug)]
pub struct SocketBypass {
    tunnel: Interface,
    config: SocketBypassConfig,
    journal: Journal,
    gateways: Gateways,
    inner: imp::Bypass,
}

impl SocketBypass {
    /// Starts bypassing the tunnel `tunnel` (whose default routes the
    /// physical gateways are looked up around), after undoing whatever a
    /// previous run left in `journal`. On Linux, installs the rules and
    /// the table; elsewhere it only finds the physical interfaces, and
    /// `journal` is never written.
    ///
    /// # Errors
    ///
    /// [`LinkError::Config`] for an invalid `config`, [`LinkError::Os`]
    /// when the routing table cannot be read or a rule or route is
    /// refused, [`LinkError::Journal`]. What was installed before the
    /// failure is removed again.
    pub async fn new(
        tunnel: &Interface,
        config: &SocketBypassConfig,
        journal: Journal,
    ) -> Result<Self, LinkError> {
        config.validate()?;
        if let Err(error) = Self::recover(&journal).await {
            tracing::warn!(%error, "cannot undo the previous run's socket bypass");
        }
        let gateways = Gateways::find(tunnel).await?;
        let inner = imp::Bypass::install(config, &journal, &gateways)?;
        tracing::info!(
            tunnel = %tunnel,
            v4 = ?gateways.v4.as_ref().map(ToString::to_string),
            v6 = ?gateways.v6.as_ref().map(ToString::to_string),
            "socket bypass installed"
        );
        Ok(Self {
            tunnel: tunnel.clone(),
            config: *config,
            journal,
            gateways,
            inner,
        })
    }

    /// The physical default gateway of a family (`ipv6`), `None` while it
    /// has none.
    #[must_use]
    pub const fn gateway(&self, ipv6: bool) -> Option<&Gateway> {
        if ipv6 {
            self.gateways.v6.as_ref()
        } else {
            self.gateways.v4.as_ref()
        }
    }

    /// Makes `socket`'s traffic bypass the tunnel: the mark on Linux, the
    /// physical interface of its family on macOS (an IPv6 socket takes the
    /// IPv6 gateway's interface, or the IPv4 one's) and Windows (a
    /// dual-stack socket gets both). On macOS and Windows a family without
    /// a gateway leaves the socket as it is until a
    /// [`SocketBypass::refresh`] asks for it again.
    ///
    /// # Errors
    ///
    /// The socket refused the option (Linux: missing privileges).
    #[cfg(unix)]
    pub fn apply(&self, socket: &impl std::os::fd::AsFd) -> std::io::Result<()> {
        self.inner
            .apply(socket.as_fd(), &self.config, &self.gateways)
    }

    /// Makes `socket`'s traffic bypass the tunnel: the physical interface
    /// of its family (a dual-stack socket gets both). A family without a
    /// gateway leaves the socket as it is until a
    /// [`SocketBypass::refresh`] asks for it again.
    ///
    /// # Errors
    ///
    /// The socket refused the option.
    #[cfg(windows)]
    pub fn apply(&self, socket: &impl std::os::windows::io::AsSocket) -> std::io::Result<()> {
        self.inner
            .apply(socket.as_socket(), &self.config, &self.gateways)
    }

    /// Follows the physical default gateways after the network changed.
    ///
    /// # Errors
    ///
    /// [`LinkError`] when the routing table cannot be read or (Linux) a
    /// route is refused.
    pub async fn refresh(&mut self) -> Result<BypassChange, LinkError> {
        let gateways = Gateways::find(&self.tunnel).await?;
        if gateways == self.gateways {
            return Ok(BypassChange::Unchanged);
        }
        let change = if self.inner.follow(&self.config, &gateways)? {
            BypassChange::Rerouted
        } else if imp::BINDS_TO_INTERFACE && self.gateways.rebind_needed(&gateways) {
            BypassChange::ReapplySockets
        } else {
            BypassChange::Unchanged
        };
        tracing::info!(
            v4 = ?gateways.v4.as_ref().map(ToString::to_string),
            v6 = ?gateways.v6.as_ref().map(ToString::to_string),
            ?change,
            "socket bypass follows the default gateways"
        );
        self.gateways = gateways;
        Ok(change)
    }

    /// Removes the rules and table routes (Linux), puts back the
    /// `rp_filter` values it loosened, and removes the journal. Sockets
    /// keep their mark or interface binding; on Linux their traffic then
    /// follows the main table again.
    ///
    /// # Errors
    ///
    /// The first removal that failed; the journal is then kept for
    /// [`SocketBypass::recover`].
    #[expect(
        clippy::unused_async,
        reason = "async like every desktop primitive; the kernel answers inline today"
    )]
    pub async fn cleanup(mut self) -> Result<(), LinkError> {
        self.inner.uninstall(&self.config)?;
        Self::remove_journal(&self.journal)
    }

    /// Undoes what the run that wrote `journal` left (Linux: its rules,
    /// every route of its table and the `rp_filter` values it loosened),
    /// then removes the journal. Nothing to do without a journal.
    ///
    /// # Errors
    ///
    /// [`LinkError`] when the journal cannot be read or removed, or a
    /// removal failed (the journal is then kept).
    #[expect(
        clippy::unused_async,
        reason = "async like every desktop primitive; the kernel answers inline today"
    )]
    pub async fn recover(journal: &Journal) -> Result<(), LinkError> {
        let Some(text) = journal
            .read()
            .map_err(|source| LinkError::journal(journal, source))?
        else {
            return Ok(());
        };
        let record = Record::parse(&text);
        imp::Bypass::recover(record.config.as_ref(), &record.rp_filter)?;
        Self::remove_journal(journal)
    }

    fn remove_journal(journal: &Journal) -> Result<(), LinkError> {
        journal
            .remove()
            .map_err(|source| LinkError::journal(journal, source))
    }
}

/// The `IP_UNICAST_IF` value for interface `index`: unlike every other
/// interface index Windows takes, it is in network byte order.
#[cfg(any(target_os = "windows", test))]
const fn ipv4_unicast_if(index: u32) -> u32 {
    index.to_be()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_wants_ipv4_interfaces_in_network_order() {
        assert_eq!(ipv4_unicast_if(7).to_ne_bytes(), [0, 0, 0, 7]);
        assert_eq!(ipv4_unicast_if(0x0102_0304).to_ne_bytes(), [1, 2, 3, 4]);
    }

    #[test]
    fn ipv6_sockets_fall_back_to_the_ipv4_interface() {
        let v4_only = Gateways {
            v4: Some(gateway(2)),
            v6: None,
        };
        assert_eq!(v4_only.index_for(false), Some(2));
        assert_eq!(v4_only.index_for(true), Some(2));
        let split = Gateways {
            v4: Some(gateway(2)),
            v6: Some(gateway(5)),
        };
        assert_eq!(split.index_for(true), Some(5));
        assert_eq!(Gateways::default().index_for(true), None);
    }

    fn gateway(index: u32) -> Gateway {
        Gateway::new(Interface::for_test("phys", index), None)
    }

    #[test]
    fn config_validates_and_roundtrips_through_the_journal() {
        let config = SocketBypassConfig::default()
            .mark(NonZeroU32::new(0x51).unwrap())
            .table(1000)
            .priority(200);
        assert!(config.validate().is_ok());
        assert!(!config.loosens_rp_filter());
        let text = Record::render(&config, &[]);
        assert!(text.starts_with(JOURNAL_HEADER));
        assert_eq!(
            Record::parse(&text),
            Record {
                config: Some(config),
                rp_filter: Vec::new()
            }
        );
        assert_eq!(Record::parse("other v9\nconfig 1 2 3\n"), Record::default());
        assert_eq!(
            Record::parse(&format!("{JOURNAL_HEADER}\nconfig 0 1000 200\n")).config,
            None
        );
        for table in [0, 253, 254, 255] {
            assert!(matches!(
                SocketBypassConfig::default().table(table).validate(),
                Err(LinkError::Config { .. })
            ));
        }
        assert!(
            SocketBypassConfig::default()
                .priority(MAX_PRIORITY)
                .validate()
                .is_ok()
        );
        assert!(
            SocketBypassConfig::default()
                .priority(MAX_PRIORITY + 1)
                .validate()
                .is_err()
        );
        // A journal holding an invalid configuration is not acted on.
        assert_eq!(
            Record::parse(&format!("{JOURNAL_HEADER}\nconfig 7 254 100\n")).config,
            None
        );
    }

    #[test]
    fn loosened_rp_filter_switches_roundtrip_through_the_journal() {
        let config = SocketBypassConfig::default().loosen_rp_filter(true);
        assert!(config.loosens_rp_filter());
        let changes = vec![
            RpFilterChange {
                scope: "all".to_owned(),
                previous: 1,
            },
            RpFilterChange {
                scope: "wlp2s0".to_owned(),
                previous: 1,
            },
        ];
        let record = Record::parse(&Record::render(&config, &changes));
        assert_eq!(record.rp_filter, changes);
        // The journal records what changed, not the request.
        assert_eq!(record.config, Some(config.loosen_rp_filter(false)));
    }

    #[test]
    fn damaged_rp_filter_entries_are_skipped() {
        let text = format!(
            "{JOURNAL_HEADER}\nconfig 0 1000 200\nrp-filter ../../kernel 1\nrp-filter eth0 7\n\
             rp-filter eth0\nrp-filter a-very-long-interface 1\nrp-filter eth1 0\n"
        );
        let record = Record::parse(&text);
        // The configuration is invalid, but the readable switch is still
        // restored.
        assert_eq!(record.config, None);
        assert_eq!(
            record.rp_filter,
            vec![RpFilterChange {
                scope: "eth1".to_owned(),
                previous: 0,
            }]
        );
        for bad in ["", ".", "..", "a/b", "a b"] {
            assert!(!RpFilterChange::valid_scope(bad), "{bad:?}");
        }
        assert!(RpFilterChange::valid_scope("all"));
    }

    #[test]
    fn sockets_are_bound_again_only_when_an_interface_changes() {
        let both = Gateways {
            v4: Some(gateway(2)),
            v6: Some(gateway(2)),
        };
        assert!(!both.rebind_needed(&both.clone()));
        let offline = Gateways::default();
        assert!(!both.rebind_needed(&offline), "nothing better to bind to");
        assert!(offline.rebind_needed(&both));
        let moved = Gateways {
            v4: Some(gateway(3)),
            v6: Some(gateway(2)),
        };
        assert!(both.rebind_needed(&moved));
        let v6_lost = Gateways {
            v4: Some(gateway(2)),
            v6: None,
        };
        assert!(!both.rebind_needed(&v6_lost));
    }
}
