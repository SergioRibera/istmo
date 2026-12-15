//! Linux: the socket carries a firewall mark, and three rules per family
//! route marked packets around the tunnel's routes in the main table:
//!
//! 1. `fwmark M lookup main suppress_prefixlength 1`: every main-table
//!    route except the default routes and the tunnel's `/1` halves, so
//!    on-link peers and fixed host routes still apply;
//! 2. `fwmark M lookup T`: the bypass's own table, holding the physical
//!    default route of each family;
//! 3. `fwmark M unreachable`: without a physical gateway a marked packet
//!    fails instead of falling through to the tunnel.
//!
//! Routes of the tunnel more specific than `/1` (the mesh prefixes) still
//! capture marked packets; those only loop back into the tunnel.
//!
//! Replies to marked sockets arrive on the physical interface from
//! addresses the main table routes into the tunnel, which strict reverse
//! path filtering drops. On request the bypass loosens it (journaled
//! before every write, restored on cleanup and recovery).

use std::fs;
use std::io;
use std::net::IpAddr;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::path::{Path, PathBuf};

use super::{Gateways, Record, RpFilterChange, SocketBypassConfig};
use crate::desktop::link::{LinkError, MarkAction, MarkRule, Rtnetlink};
use crate::desktop::{Interface, IpPrefix, Journal};

/// Linux binds no socket to an interface: the mark follows the table.
pub(super) const BINDS_TO_INTERFACE: bool = false;

/// The main table's id.
const MAIN_TABLE: u32 = 254;

/// The rule that hides routes this short or shorter: the default routes
/// and the tunnel's `/1` halves.
const SUPPRESS_PREFIX_LEN: u32 = 1;

/// A removal of a rule that keeps succeeding stops after this many: the
/// kernel keeps duplicate rules, and a crashed run may have left a few.
const MAX_DUPLICATES: usize = 16;

/// The IPv4 per-interface switches; `rp_filter` lives in each.
const IPV4_CONF: &str = "/proc/sys/net/ipv4/conf";

/// `rp_filter` values: strict drops packets whose source the receiving
/// interface would not route back to; loose only asks for any route.
const RP_FILTER_STRICT: u8 = 1;
const RP_FILTER_LOOSE: u8 = 2;

/// The switch that applies to every interface (the stricter of it and the
/// interface's own wins).
const RP_FILTER_ALL: &str = "all";

/// A default route in the bypass's table.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TableRoute {
    ipv6: bool,
    interface: Interface,
    gateway: Option<IpAddr>,
}

impl TableRoute {
    const fn default_prefix(&self) -> IpPrefix {
        IpPrefix::default_route(self.ipv6)
    }

    /// The routes `gateways` call for.
    fn desired(gateways: &Gateways) -> Vec<Self> {
        [(false, &gateways.v4), (true, &gateways.v6)]
            .into_iter()
            .filter_map(|(ipv6, gateway)| {
                gateway.as_ref().map(|gateway| Self {
                    ipv6,
                    interface: gateway.interface().clone(),
                    gateway: gateway.address(),
                })
            })
            .collect()
    }
}

/// The rules of `config`, both families, in the order they are added.
fn rules(config: &SocketBypassConfig) -> Vec<MarkRule> {
    let mark = config.mark.get();
    [false, true]
        .into_iter()
        .flat_map(|ipv6| {
            [
                (config.priority + 2, MarkAction::Unreachable),
                (
                    config.priority + 1,
                    MarkAction::Lookup {
                        table: config.table,
                        suppress_prefix_len: None,
                    },
                ),
                (
                    config.priority,
                    MarkAction::Lookup {
                        table: MAIN_TABLE,
                        suppress_prefix_len: Some(SUPPRESS_PREFIX_LEN),
                    },
                ),
            ]
            .map(|(priority, action)| MarkRule {
                ipv6,
                priority,
                mark,
                action,
            })
        })
        .collect()
}

/// The rules, the table routes and the loosened `rp_filter` switches
/// this process installed.
#[derive(Debug)]
pub(super) struct Bypass {
    backend: Rtnetlink,
    routes: Vec<TableRoute>,
    journal: Journal,
    rp_filter: Vec<RpFilterChange>,
}

impl Bypass {
    /// Records `config` in `journal`, then fills the table and adds the
    /// rules; undone again on failure.
    pub(super) fn install(
        config: &SocketBypassConfig,
        journal: &Journal,
        gateways: &Gateways,
    ) -> Result<Self, LinkError> {
        journal
            .write(&Record::render(config, &[]))
            .map_err(|source| LinkError::journal(journal, source))?;
        let backend = Rtnetlink::open().map_err(|source| LinkError::os("open", "", source))?;
        let mut bypass = Self {
            backend,
            routes: Vec::new(),
            journal: journal.clone(),
            rp_filter: Vec::new(),
        };
        let installed = bypass.follow(config, gateways).and_then(|_| {
            rules(config)
                .iter()
                .try_for_each(|rule| bypass.add_rule(rule))
        });
        if let Err(error) = installed {
            if let Err(undo) = bypass.uninstall(config) {
                tracing::warn!(error = %undo, "cannot undo a partly installed socket bypass");
            } else if let Err(undo) = journal.remove() {
                tracing::warn!(error = %undo, "cannot remove the socket bypass journal");
            }
            return Err(error);
        }
        Ok(bypass)
    }

    /// Adds `rule` once, removing copies a previous run left first.
    fn add_rule(&mut self, rule: &MarkRule) -> Result<(), LinkError> {
        remove_all(&mut self.backend, rule)?;
        self.backend
            .add_rule(rule)
            .map_err(|source| LinkError::os("add socket bypass rule", rule.priority, source))
    }

    /// Moves the table's default routes to `gateways` and, when asked,
    /// loosens strict reverse path filtering on the IPv4 gateway's
    /// interface. Returns whether a route changed.
    pub(super) fn follow(
        &mut self,
        config: &SocketBypassConfig,
        gateways: &Gateways,
    ) -> Result<bool, LinkError> {
        let desired = TableRoute::desired(gateways);
        let mut changed = false;
        for route in self.routes.clone() {
            if desired.contains(&route) {
                continue;
            }
            match self.backend.remove_table_route(
                config.table,
                &route.interface,
                route.default_prefix(),
                route.gateway,
            ) {
                Err(source) if source.kind() != io::ErrorKind::NotFound => {
                    return Err(LinkError::os(
                        "remove socket bypass route",
                        route.default_prefix(),
                        source,
                    ));
                }
                _ => {}
            }
            self.routes.retain(|r| *r != route);
            changed = true;
        }
        for route in desired {
            if self.routes.contains(&route) {
                continue;
            }
            self.backend
                .add_table_route(
                    config.table,
                    &route.interface,
                    route.default_prefix(),
                    route.gateway,
                )
                .map_err(|source| {
                    LinkError::os("add socket bypass route", route.default_prefix(), source)
                })?;
            tracing::debug!(interface = %route.interface, gateway = ?route.gateway, table = config.table, "socket bypass route added");
            self.routes.push(route);
            changed = true;
        }
        if config.loosen_rp_filter {
            self.loosen_rp_filter(config, gateways)?;
        }
        Ok(changed)
    }

    /// Sets the switches that make the IPv4 gateway interface's filter
    /// strict to loose. Interfaces loosened before stay loose until the
    /// bypass is removed.
    fn loosen_rp_filter(
        &mut self,
        config: &SocketBypassConfig,
        gateways: &Gateways,
    ) -> Result<(), LinkError> {
        let Some(gateway) = &gateways.v4 else {
            return Ok(());
        };
        let interface = gateway.interface().name();
        if !RpFilterChange::valid_scope(interface) {
            tracing::warn!(%interface, "reverse path filtering left alone: unexpected interface name");
            return Ok(());
        }
        let all = read_rp_filter(RP_FILTER_ALL)?;
        let own = read_rp_filter(interface)?;
        if all.max(own) != RP_FILTER_STRICT {
            return Ok(());
        }
        for (scope, previous) in [(RP_FILTER_ALL, all), (interface, own)] {
            if previous == RP_FILTER_STRICT {
                self.loosen_switch(config, scope, previous)?;
            }
        }
        Ok(())
    }

    /// Records `scope`'s value in the journal, then sets it to loose.
    fn loosen_switch(
        &mut self,
        config: &SocketBypassConfig,
        scope: &str,
        previous: u8,
    ) -> Result<(), LinkError> {
        self.rp_filter.push(RpFilterChange {
            scope: scope.to_owned(),
            previous,
        });
        self.save(config)?;
        if let Err(source) = write_rp_filter(scope, RP_FILTER_LOOSE) {
            self.rp_filter.pop();
            self.save(config)?;
            return Err(LinkError::os(
                "loosen reverse path filtering",
                rp_filter_path(scope).display(),
                source,
            ));
        }
        tracing::info!(%scope, previous, "reverse path filtering loosened for the socket bypass");
        Ok(())
    }

    fn save(&self, config: &SocketBypassConfig) -> Result<(), LinkError> {
        self.journal
            .write(&Record::render(config, &self.rp_filter))
            .map_err(|source| LinkError::journal(&self.journal, source))
    }

    /// Sets the mark on `socket`.
    #[expect(
        clippy::unused_self,
        reason = "same signature on every platform; the mark needs no state"
    )]
    pub(super) fn apply(
        &self,
        socket: BorrowedFd<'_>,
        config: &SocketBypassConfig,
        _gateways: &Gateways,
    ) -> io::Result<()> {
        let mark = config.mark.get();
        // SAFETY: `socket` is open for the call, `mark` outlives it and the
        // length is its size.
        let rc = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_MARK,
                (&raw const mark).cast(),
                socklen_of::<u32>(),
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// Removes the rules, empties the table and restores `rp_filter`.
    pub(super) fn uninstall(&mut self, config: &SocketBypassConfig) -> Result<(), LinkError> {
        let removed = remove_everything(&mut self.backend, config);
        self.routes.clear();
        let restored = restore_rp_filter(&self.rp_filter);
        if restored.is_ok() {
            self.rp_filter.clear();
        }
        removed.and(restored)
    }

    /// Removes what a run left: the rules and every route of the table of
    /// its `config` (when the journal still names a valid one), and puts
    /// back the `rp_filter` values it recorded.
    pub(super) fn recover(
        config: Option<&SocketBypassConfig>,
        rp_filter: &[RpFilterChange],
    ) -> Result<(), LinkError> {
        let removed = config.map_or(Ok(()), |config| {
            let mut backend =
                Rtnetlink::open().map_err(|source| LinkError::os("open", "", source))?;
            remove_everything(&mut backend, config)
        });
        let restored = restore_rp_filter(rp_filter);
        removed.and(restored)
    }
}

fn rp_filter_path(scope: &str) -> PathBuf {
    Path::new(IPV4_CONF).join(scope).join("rp_filter")
}

fn read_rp_filter(scope: &str) -> Result<u8, LinkError> {
    let path = rp_filter_path(scope);
    let text = fs::read_to_string(&path)
        .map_err(|source| LinkError::os("read reverse path filtering", path.display(), source))?;
    text.trim().parse().map_err(|_| {
        LinkError::os(
            "read reverse path filtering",
            path.display(),
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected value {text:?}"),
            ),
        )
    })
}

fn write_rp_filter(scope: &str, value: u8) -> io::Result<()> {
    fs::write(rp_filter_path(scope), format!("{value}\n"))
}

/// Puts the recorded values back, last change first. A switch that is no
/// longer loose was changed by someone else since and is left alone; one
/// whose interface is gone needs nothing. The first failure after trying
/// them all.
fn restore_rp_filter(changes: &[RpFilterChange]) -> Result<(), LinkError> {
    let mut first = None;
    for change in changes.iter().rev() {
        let path = rp_filter_path(&change.scope);
        let current = match fs::read_to_string(&path) {
            Ok(text) => text.trim().parse::<u8>().ok(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(source) => {
                first.get_or_insert_with(|| {
                    LinkError::os("read reverse path filtering", path.display(), source)
                });
                continue;
            }
        };
        if current != Some(RP_FILTER_LOOSE) {
            tracing::info!(scope = %change.scope, ?current, "reverse path filtering changed by someone else; left as is");
            continue;
        }
        match write_rp_filter(&change.scope, change.previous) {
            Ok(()) => {
                tracing::info!(scope = %change.scope, value = change.previous, "reverse path filtering restored");
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(source) => {
                let error = LinkError::os("restore reverse path filtering", path.display(), source);
                tracing::warn!(%error, "cannot restore reverse path filtering");
                first.get_or_insert(error);
            }
        }
    }
    first.map_or(Ok(()), Err)
}

/// Every rule of `config` (with its duplicates) and every route of its
/// table; the first failure after trying them all.
fn remove_everything(
    backend: &mut Rtnetlink,
    config: &SocketBypassConfig,
) -> Result<(), LinkError> {
    let mut first = None;
    for rule in rules(config).iter().rev() {
        if let Err(error) = remove_all(backend, rule) {
            tracing::warn!(%error, "cannot remove a socket bypass rule");
            first.get_or_insert(error);
        }
    }
    if let Err(source) = backend.flush_table(config.table) {
        let error = LinkError::os("empty routing table", config.table, source);
        tracing::warn!(%error, "cannot remove the socket bypass routes");
        first.get_or_insert(error);
    }
    first.map_or(Ok(()), Err)
}

/// Removes `rule` and its duplicates.
fn remove_all(backend: &mut Rtnetlink, rule: &MarkRule) -> Result<(), LinkError> {
    for _ in 0..MAX_DUPLICATES {
        match backend.remove_rule(rule) {
            Ok(()) => {}
            Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(source) => {
                return Err(LinkError::os(
                    "remove socket bypass rule",
                    rule.priority,
                    source,
                ));
            }
        }
    }
    Ok(())
}

/// `size_of::<T>()` as a `socklen_t`.
const fn socklen_of<T>() -> libc::socklen_t {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "socket option values are a few bytes"
    )]
    let len = size_of::<T>() as libc::socklen_t;
    len
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_come_before_main_and_end_unreachable() {
        let config = SocketBypassConfig::default().priority(300).table(1000);
        let rules = rules(&config);
        assert_eq!(rules.len(), 6);
        for family in rules.chunks(3) {
            let ipv6 = family[0].ipv6;
            assert!(family.iter().all(|rule| rule.ipv6 == ipv6));
            assert_eq!(
                family.iter().map(|rule| rule.priority).collect::<Vec<_>>(),
                [302, 301, 300]
            );
            assert_eq!(family[0].action, MarkAction::Unreachable);
            assert_eq!(
                family[1].action,
                MarkAction::Lookup {
                    table: 1000,
                    suppress_prefix_len: None
                }
            );
            assert_eq!(
                family[2].action,
                MarkAction::Lookup {
                    table: MAIN_TABLE,
                    suppress_prefix_len: Some(1)
                }
            );
        }
        assert!(
            rules
                .iter()
                .all(|rule| rule.mark == config.firewall_mark().get())
        );
    }
}
