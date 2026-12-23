//! macOS and Windows have no policy routing by destination: the longest
//! prefix wins whoever added it. Each route of another interface that
//! would take a destination out of the tunnel is covered by its two
//! halves through the tunnel, which are one bit more specific. The routes
//! leave with the tunnel's interface, so a crashed run leaves nothing.

use std::collections::BTreeSet;
use std::net::IpAddr;

use super::RouteGuardConfig;
use crate::desktop::IpPrefix;
#[cfg(not(target_os = "linux"))]
use crate::desktop::{
    Interface,
    link::{LinkError, Routes},
};

/// Whether every address of `route` is one no router forwards anyway:
/// loopback, multicast, broadcast, "this network" and IPv6 link-local.
fn local_only(route: IpPrefix) -> bool {
    match route.network() {
        IpAddr::V4(v4) => {
            v4.is_loopback() || v4.is_multicast() || v4.is_broadcast() || v4.octets()[0] == 0
        }
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_multicast() || v6.is_unicast_link_local(),
    }
}

/// The two halves of `route`; none for a single address.
fn halves(route: IpPrefix) -> impl Iterator<Item = IpPrefix> {
    let len = route.prefix_len() + 1;
    let upper = match route.network() {
        IpAddr::V4(v4) => 32_u32
            .checked_sub(u32::from(len))
            .map(|bit| IpAddr::V4((u32::from(v4) | (1 << bit)).into())),
        IpAddr::V6(v6) => 128_u32
            .checked_sub(u32::from(len))
            .map(|bit| IpAddr::V6((u128::from(v6) | (1 << bit)).into())),
    };
    [Some(route.network()), upper]
        .into_iter()
        .flatten()
        .filter_map(move |addr| IpPrefix::new(addr, len).ok())
}

/// The routes through the tunnel that cover `physical`, the routes of the
/// other interfaces.
fn covers(physical: &BTreeSet<IpPrefix>, config: &RouteGuardConfig) -> BTreeSet<IpPrefix> {
    let direct = |route: &IpPrefix| {
        config.direct.iter().any(|range| range.covers(route))
            && !config
                .tunnel
                .iter()
                .any(|own| own.covers(route) || route.covers(own))
    };
    physical
        .iter()
        .filter(|route| !route.is_default() && !local_only(**route) && !direct(route))
        .flat_map(|route| halves(*route))
        // A half that is a physical route itself gets its own halves.
        .filter(|half| !physical.contains(half) && !direct(half))
        .collect()
}

#[cfg(not(target_os = "linux"))]
#[derive(Debug)]
pub(super) struct Guard {
    routes: Routes,
    tunnel: Interface,
    installed: BTreeSet<IpPrefix>,
}

#[cfg(not(target_os = "linux"))]
impl Guard {
    pub(super) fn open(tunnel: &Interface) -> Result<Self, LinkError> {
        Ok(Self {
            routes: Routes::open().map_err(|source| LinkError::os("open", "", source))?,
            tunnel: tunnel.clone(),
            installed: BTreeSet::new(),
        })
    }

    pub(super) fn install(&mut self, config: &RouteGuardConfig) -> Result<(), LinkError> {
        self.refresh(config).map(|_| ())
    }

    pub(super) fn change(
        &mut self,
        _old: &RouteGuardConfig,
        new: &RouteGuardConfig,
    ) -> Result<(), LinkError> {
        self.refresh(new).map(|_| ())
    }

    pub(super) fn refresh(&mut self, config: &RouteGuardConfig) -> Result<bool, LinkError> {
        let physical = self
            .routes
            .routes_outside(&self.tunnel)
            .map_err(|source| LinkError::os("read the routing table", "", source))?;
        self.set(&covers(&physical, config))
    }

    pub(super) fn uninstall(&mut self, _config: &RouteGuardConfig) -> Result<(), LinkError> {
        self.set(&BTreeSet::new()).map(|_| ())
    }

    #[expect(clippy::unnecessary_wraps, reason = "same signature on every platform")]
    pub(super) const fn recover(_config: &RouteGuardConfig) -> Result<(), LinkError> {
        Ok(())
    }

    /// Adds what is missing, then removes what is no longer wanted;
    /// whether anything changed.
    fn set(&mut self, wanted: &BTreeSet<IpPrefix>) -> Result<bool, LinkError> {
        let added: Vec<_> = wanted.difference(&self.installed).copied().collect();
        let removed: Vec<_> = self.installed.difference(wanted).copied().collect();
        for route in &added {
            self.routes
                .add_route(&self.tunnel, *route, None)
                .map_err(|source| LinkError::os("add route guard route", route, source))?;
            self.installed.insert(*route);
        }
        for route in &removed {
            match self.routes.remove_route(&self.tunnel, *route, None) {
                Err(source) if source.kind() != std::io::ErrorKind::NotFound => {
                    return Err(LinkError::os("remove route guard route", route, source));
                }
                _ => {
                    self.installed.remove(route);
                }
            }
        }
        Ok(!added.is_empty() || !removed.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(list: &[&str]) -> BTreeSet<IpPrefix> {
        list.iter().map(|text| text.parse().unwrap()).collect()
    }

    fn config() -> RouteGuardConfig {
        RouteGuardConfig::default().tunnel("100.64.0.0/10".parse().unwrap())
    }

    #[test]
    fn public_routes_are_covered_and_private_ones_are_not() {
        let physical = set(&[
            "0.0.0.0/0",
            "192.168.1.0/24",
            "203.0.113.0/24",
            "8.0.0.0/7",
            "100.64.8.0/24",
            "2001:db8:1::/64",
            "fe80::/64",
            "224.0.0.0/4",
            "127.0.0.0/8",
            "192.168.1.7/32",
            "203.0.113.7/32",
        ]);
        let public = [
            "203.0.113.0/25",
            "203.0.113.128/25",
            "8.0.0.0/8",
            "9.0.0.0/8",
            "100.64.8.0/25",
            "100.64.8.128/25",
            "2001:db8:1::/65",
            "2001:db8:1:0:8000::/65",
        ];
        assert_eq!(covers(&physical, &config().private_direct()), set(&public));
        let mut closed = set(&public);
        closed.extend(set(&["192.168.1.0/25", "192.168.1.128/25"]));
        assert_eq!(covers(&physical, &config()), closed);
    }

    #[test]
    fn halves_that_are_routes_or_direct_are_left_to_themselves() {
        assert_eq!(
            covers(
                &set(&["203.0.113.0/24", "203.0.113.0/25"]),
                &config().private_direct()
            ),
            set(&["203.0.113.128/25", "203.0.113.0/26", "203.0.113.64/26"])
        );
        // 10.0.0.0/7 holds the private 10.0.0.0/8 and the public 11.0.0.0/8.
        assert_eq!(
            covers(&set(&["10.0.0.0/7"]), &config().private_direct()),
            set(&["11.0.0.0/8"])
        );
    }
}
