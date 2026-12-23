//! Linux: three priorities of rules per family ahead of the main table:
//!
//! 1. `to <tunnel prefix> lookup T`: the tunnel's own prefixes;
//! 2. `to <direct range> lookup main`: the host's routes for the ranges
//!    the local network may take, the tunnel's `/1` halves for the rest;
//! 3. `lookup T`: everything else, where `T` holds only default routes
//!    through the tunnel.
//!
//! A socket bound to another interface finds no route in `T` and goes on
//! to the main table, so DHCP and neighbor discovery keep working.

use std::collections::BTreeSet;

use super::RouteGuardConfig;
use crate::desktop::link::{LinkError, PolicyRule, Rtnetlink, RuleAction};
use crate::desktop::{Interface, IpPrefix};

/// The main table's id.
const MAIN_TABLE: u32 = 254;

/// The rules of `config`, both families, in the order they are added: a
/// destination is let out before the rule that would catch it is there.
fn rules(config: &RouteGuardConfig) -> BTreeSet<PolicyRule> {
    let lookup = |table| RuleAction::Lookup {
        table,
        suppress_prefix_len: None,
    };
    let to = |priority, table| {
        move |prefix: &IpPrefix| PolicyRule {
            priority,
            ipv6: prefix.is_ipv6(),
            mark: None,
            to: Some(*prefix),
            action: lookup(table),
        }
    };
    let rest = [false, true].map(|ipv6| PolicyRule {
        priority: config.priority + 2,
        ipv6,
        mark: None,
        to: None,
        action: lookup(config.table),
    });
    config
        .tunnel
        .iter()
        .map(to(config.priority, config.table))
        .chain(
            config
                .direct
                .iter()
                .map(to(config.priority + 1, MAIN_TABLE)),
        )
        .chain(rest)
        .collect()
}

#[derive(Debug)]
pub(super) struct Guard {
    backend: Rtnetlink,
    tunnel: Interface,
}

impl Guard {
    pub(super) fn open(tunnel: &Interface) -> Result<Self, LinkError> {
        Ok(Self {
            backend: Rtnetlink::open().map_err(|source| LinkError::os("open", "", source))?,
            tunnel: tunnel.clone(),
        })
    }

    pub(super) fn install(&mut self, config: &RouteGuardConfig) -> Result<(), LinkError> {
        for ipv6 in [false, true] {
            let route = IpPrefix::default_route(ipv6);
            self.backend
                .add_table_route(config.table, &self.tunnel, route, None)
                .map_err(|source| LinkError::os("add route guard route", route, source))?;
        }
        rules(config).iter().try_for_each(|rule| self.add(rule))
    }

    /// Adds the rules only `new` has, then removes those only `old` has.
    pub(super) fn change(
        &mut self,
        old: &RouteGuardConfig,
        new: &RouteGuardConfig,
    ) -> Result<(), LinkError> {
        let (old, new) = (rules(old), rules(new));
        new.difference(&old).try_for_each(|rule| self.add(rule))?;
        old.difference(&new)
            .try_for_each(|rule| self.backend.remove_every_rule(rule))
    }

    fn add(&mut self, rule: &PolicyRule) -> Result<(), LinkError> {
        self.backend.remove_every_rule(rule)?;
        self.backend
            .add_rule(rule)
            .map_err(|source| LinkError::os("add route guard rule", rule.priority, source))
    }

    #[expect(
        clippy::unnecessary_wraps,
        clippy::unused_self,
        clippy::needless_pass_by_ref_mut,
        reason = "same signature on every platform"
    )]
    pub(super) const fn refresh(&mut self, _config: &RouteGuardConfig) -> Result<bool, LinkError> {
        Ok(false)
    }

    pub(super) fn uninstall(&mut self, config: &RouteGuardConfig) -> Result<(), LinkError> {
        remove_everything(&mut self.backend, config)
    }

    pub(super) fn recover(config: &RouteGuardConfig) -> Result<(), LinkError> {
        let mut backend = Rtnetlink::open().map_err(|source| LinkError::os("open", "", source))?;
        remove_everything(&mut backend, config)
    }
}

/// Every rule of `config`, the last ones first so nothing new is caught
/// while the exceptions go, and every route of its table; the first
/// failure after trying them all.
fn remove_everything(backend: &mut Rtnetlink, config: &RouteGuardConfig) -> Result<(), LinkError> {
    let mut first = None;
    for rule in rules(config).iter().rev() {
        if let Err(error) = backend.remove_every_rule(rule) {
            tracing::warn!(%error, "cannot remove a route guard rule");
            first.get_or_insert(error);
        }
    }
    if let Err(source) = backend.flush_table(config.table) {
        let error = LinkError::os("empty routing table", config.table, source);
        tracing::warn!(%error, "cannot remove the route guard's routes");
        first.get_or_insert(error);
    }
    first.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tunnel_comes_first_and_the_rest_last() {
        let config = RouteGuardConfig::default()
            .priority(300)
            .table(1000)
            .tunnel("100.64.0.0/10".parse().unwrap())
            .direct("10.0.0.0/8".parse().unwrap());
        let v4: Vec<_> = rules(&config)
            .into_iter()
            .filter(|rule| !rule.ipv6)
            .map(|rule| {
                let RuleAction::Lookup { table, .. } = rule.action else {
                    panic!("{rule:?}");
                };
                assert_eq!(rule.mark, None);
                (rule.priority, rule.to.map(|to| to.to_string()), table)
            })
            .collect();
        assert_eq!(
            v4,
            [
                (300, Some("100.64.0.0/10".to_owned()), 1000),
                (301, Some("10.0.0.0/8".to_owned()), MAIN_TABLE),
                (302, None, 1000),
            ]
        );
    }
}
