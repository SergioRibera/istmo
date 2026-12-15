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

use std::io;
use std::net::IpAddr;
use std::os::fd::{AsRawFd, BorrowedFd};

use super::{Gateways, SocketBypassConfig};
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

/// The rules and the table routes this process installed.
#[derive(Debug)]
pub(super) struct Bypass {
    backend: Rtnetlink,
    routes: Vec<TableRoute>,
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
            .write(&config.render())
            .map_err(|source| LinkError::journal(journal, source))?;
        let backend = Rtnetlink::open().map_err(|source| LinkError::os("open", "", source))?;
        let mut bypass = Self {
            backend,
            routes: Vec::new(),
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

    /// Moves the table's default routes to `gateways`. Returns whether a
    /// route changed.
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
        Ok(changed)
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

    /// Removes the rules, then empties the table.
    pub(super) fn uninstall(&mut self, config: &SocketBypassConfig) -> Result<(), LinkError> {
        let removed = remove_everything(&mut self.backend, config);
        self.routes.clear();
        removed
    }

    /// Removes what a run with `config` left: its rules and every route of
    /// its table.
    pub(super) fn recover(config: &SocketBypassConfig) -> Result<(), LinkError> {
        let mut backend = Rtnetlink::open().map_err(|source| LinkError::os("open", "", source))?;
        remove_everything(&mut backend, config)
    }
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
