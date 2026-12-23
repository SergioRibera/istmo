//! Link configuration of the tunnel interface: link up, addresses and
//! routes through it, removed again exactly as added.
//!
//! Every change is recorded in a [`Journal`] before it is made. Closing a
//! TUN device removes its addresses and routes with it on every platform,
//! so the journal matters for interfaces that outlive the process (a
//! persistent Linux TUN, an adapter another component owns) and as a
//! record of what this process did; [`LinkSetup::recover`] undoes what a
//! crashed run left.

#[cfg(any(target_os = "macos", test))]
pub(super) mod darwin_msg;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use std::collections::BTreeSet;
use std::fmt::{self, Write as _};
use std::io;
use std::net::IpAddr;
use std::path::PathBuf;

#[cfg(target_os = "linux")]
use linux as imp;
#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(target_os = "windows")]
use windows as imp;

#[cfg(not(target_os = "linux"))]
pub(crate) use imp::Backend as Routes;
#[cfg(target_os = "linux")]
pub(crate) use linux::{Backend as Rtnetlink, PolicyRule, RuleAction};
#[cfg(target_os = "macos")]
pub(crate) use macos::route_socket;

use super::journal::Entries;
use super::{Interface, IpPrefix, Journal};

const JOURNAL_HEADER: &str = "istmo-vpn link v1";

/// What the tunnel interface must carry.
///
/// ```
/// use istmo_vpn::desktop::LinkConfig;
///
/// let config = LinkConfig::default()
///     .address("100.64.0.7/32".parse().unwrap())
///     .route("100.64.0.0/10".parse().unwrap());
/// assert_eq!(config.routes().len(), 1);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkConfig {
    addresses: Vec<IpPrefix>,
    routes: Vec<IpPrefix>,
}

impl LinkConfig {
    /// Assigns `address` (with its on-link prefix: `/32` or `/128` for a
    /// host address) to the interface. IPv6 addresses skip duplicate
    /// address detection, so they are usable at once.
    #[must_use]
    pub fn address(mut self, address: IpPrefix) -> Self {
        if !self.addresses.contains(&address) {
            self.addresses.push(address);
        }
        self
    }

    /// Routes `destination` through the interface (host bits are
    /// cleared). `0.0.0.0/0` / `::/0` make the tunnel the default route;
    /// keep a route to the underlay endpoint outside the tunnel first.
    #[must_use]
    pub fn route(mut self, destination: IpPrefix) -> Self {
        let destination = destination.truncated();
        if !self.routes.contains(&destination) {
            self.routes.push(destination);
        }
        self
    }

    /// The addresses, in order.
    #[must_use]
    pub fn addresses(&self) -> &[IpPrefix] {
        &self.addresses
    }

    /// The routes, in order.
    #[must_use]
    pub fn routes(&self) -> &[IpPrefix] {
        &self.routes
    }
}

/// What [`LinkSetup::recover`] removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Recovered {
    /// Addresses removed.
    pub addresses: usize,
    /// Routes through the tunnel removed.
    pub routes: usize,
    /// Bypass routes removed.
    pub bypass: usize,
}

/// A default route of the host, as the platform reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DefaultRoute {
    pub(crate) index: u32,
    pub(crate) gateway: Option<IpAddr>,
    pub(crate) metric: u32,
}

/// Where the host's default route leaves: the physical interface and, on
/// broadcast links, the next-hop router.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Gateway {
    interface: Interface,
    address: Option<IpAddr>,
}

impl Gateway {
    #[cfg(test)]
    pub(crate) const fn new(interface: Interface, address: Option<IpAddr>) -> Self {
        Self { interface, address }
    }

    /// The interface the default route leaves through.
    #[must_use]
    pub const fn interface(&self) -> &Interface {
        &self.interface
    }

    /// The next-hop router, `None` on point-to-point links.
    #[must_use]
    pub const fn address(&self) -> Option<IpAddr> {
        self.address
    }

    /// The host's default gateway for IPv4 (`ipv6 = false`) or IPv6,
    /// ignoring default routes through `excluding` (the tunnel) and the
    /// `/1` halves a tunnel installs. The route with the lowest metric
    /// wins. `None` when the family has no default route (offline).
    ///
    /// # Errors
    ///
    /// [`LinkError`] when the routing table cannot be read.
    #[expect(
        clippy::unused_async,
        reason = "async like every desktop primitive; the kernel answers inline today"
    )]
    pub async fn find(
        ipv6: bool,
        excluding: Option<&Interface>,
    ) -> Result<Option<Self>, LinkError> {
        let mut backend =
            imp::Backend::open().map_err(|source| LinkError::os("open", "", source))?;
        Self::find_with(&mut backend, ipv6, excluding)
    }

    fn find_with(
        backend: &mut imp::Backend,
        ipv6: bool,
        excluding: Option<&Interface>,
    ) -> Result<Option<Self>, LinkError> {
        let routes = backend
            .default_routes(ipv6)
            .map_err(|source| LinkError::os("read the default route", "", source))?;
        let Some(best) = best_default(&routes, excluding.map(Interface::index)) else {
            return Ok(None);
        };
        let interface = Interface::by_index(best.index)
            .map_err(|source| LinkError::os("look up the default interface", best.index, source))?;
        Ok(Some(Self {
            interface,
            address: best.gateway,
        }))
    }
}

impl fmt::Display for Gateway {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.address {
            Some(address) => write!(f, "{address} via {}", self.interface),
            None => write!(f, "{}", self.interface),
        }
    }
}

/// The default route with the lowest metric, not through `excluding`.
fn best_default(routes: &[DefaultRoute], excluding: Option<u32>) -> Option<DefaultRoute> {
    routes
        .iter()
        .filter(|route| Some(route.index) != excluding)
        .min_by_key(|route| route.metric)
        .copied()
}

/// A host route to an underlay endpoint through the physical gateway, so
/// traffic to it stays outside the tunnel when the tunnel is the default
/// route.
///
/// It takes every socket's traffic to that address, so it is only for
/// fixed, trusted addresses (see [`LinkSetup::set_bypass`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BypassRoute {
    destination: IpPrefix,
    gateway: Gateway,
}

impl BypassRoute {
    /// The endpoint, as a host prefix.
    #[must_use]
    pub const fn destination(&self) -> IpPrefix {
        self.destination
    }

    /// The gateway it goes through.
    #[must_use]
    pub const fn gateway(&self) -> &Gateway {
        &self.gateway
    }
}

/// The prefixes a route is installed as: `/0` becomes its two `/1`
/// halves, which win over the system's default route by being more
/// specific without replacing (and later deleting) it.
pub(crate) fn installed(route: IpPrefix) -> Vec<IpPrefix> {
    if !route.is_default() {
        return vec![route];
    }
    let halves: [&str; 2] = if route.is_ipv6() {
        ["::/1", "8000::/1"]
    } else {
        ["0.0.0.0/1", "128.0.0.0/1"]
    };
    halves.iter().filter_map(|half| half.parse().ok()).collect()
}

fn add_installed(
    backend: &mut imp::Backend,
    interface: &Interface,
    route: IpPrefix,
    gateway: Option<IpAddr>,
) -> io::Result<()> {
    for prefix in installed(route) {
        backend.add_route(interface, prefix, gateway)?;
    }
    Ok(())
}

/// Removes every installed piece of `route`; `NotFound` only when all of
/// them were already gone.
fn remove_installed(
    backend: &mut imp::Backend,
    interface: &Interface,
    route: IpPrefix,
    gateway: Option<IpAddr>,
) -> io::Result<()> {
    let mut gone = 0;
    let pieces = installed(route);
    let mut failure = None;
    for prefix in &pieces {
        match backend.remove_route(interface, *prefix, gateway) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => gone += 1,
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
    }
    match failure {
        Some(error) => Err(error),
        None if gone == pieces.len() => Err(io::Error::from(io::ErrorKind::NotFound)),
        None => Ok(()),
    }
}

/// The configuration applied to one interface, undone by
/// [`LinkSetup::cleanup`].
#[derive(Debug)]
pub struct LinkSetup {
    interface: Interface,
    journal: Journal,
    backend: imp::Backend,
    addresses: Vec<IpPrefix>,
    routes: Vec<IpPrefix>,
    bypass_targets: Vec<IpAddr>,
    bypass: Vec<BypassRoute>,
}

impl LinkSetup {
    /// Brings `interface` up and applies `config`, after undoing whatever
    /// a previous run left in `journal`.
    ///
    /// The calls are synchronous system calls (rtnetlink, `ioctl`, IP
    /// Helper) the kernel answers at once; the method is `async` so
    /// callers treat every desktop primitive alike.
    ///
    /// # Errors
    ///
    /// [`LinkError`] when the journal cannot be written or the OS refuses
    /// a change (missing privileges). What was applied before the failure
    /// is removed again.
    pub async fn apply(
        interface: &Interface,
        config: &LinkConfig,
        journal: Journal,
    ) -> Result<Self, LinkError> {
        match Self::recover(&journal).await {
            Ok(recovered) if recovered != Recovered::default() => {
                tracing::info!(
                    addresses = recovered.addresses,
                    routes = recovered.routes,
                    "removed link configuration left by a previous run"
                );
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "cannot undo the previous run's link journal"),
        }
        let backend = imp::Backend::open().map_err(|source| LinkError::os("open", "", source))?;
        imp::link_up(interface.name())
            .map_err(|source| LinkError::os("set link up", interface.name(), source))?;
        let mut setup = Self {
            interface: interface.clone(),
            journal,
            backend,
            addresses: Vec::new(),
            routes: Vec::new(),
            bypass_targets: Vec::new(),
            bypass: Vec::new(),
        };
        if let Err(error) = setup.update(config).await {
            let _ = setup.cleanup().await;
            return Err(error);
        }
        tracing::info!(
            interface = %setup.interface,
            addresses = setup.addresses.len(),
            routes = setup.routes.len(),
            "tunnel interface configured"
        );
        Ok(setup)
    }

    /// The configured interface.
    #[must_use]
    pub const fn interface(&self) -> &Interface {
        &self.interface
    }

    /// Addresses currently applied.
    #[must_use]
    pub fn addresses(&self) -> &[IpPrefix] {
        &self.addresses
    }

    /// Routes currently applied.
    #[must_use]
    pub fn routes(&self) -> &[IpPrefix] {
        &self.routes
    }

    /// Moves the interface to `config`: removes the routes and addresses
    /// it no longer lists, then adds the new ones.
    ///
    /// # Errors
    ///
    /// [`LinkError`] for the first change that failed; the changes before
    /// it stay applied and recorded.
    #[expect(
        clippy::unused_async,
        reason = "async like every desktop primitive; the kernel answers inline today"
    )]
    pub async fn update(&mut self, config: &LinkConfig) -> Result<(), LinkError> {
        let plan = Plan::new(&self.addresses, &self.routes, config);
        for route in plan.remove_routes {
            self.remove_route(route)?;
        }
        for address in plan.remove_addresses {
            self.remove_address(address)?;
        }
        for &address in config.addresses() {
            if self.addresses.contains(&address) {
                continue;
            }
            self.addresses.push(address);
            self.save()?;
            if let Err(source) = self.backend.add_address(&self.interface, address) {
                self.addresses.retain(|a| *a != address);
                self.save()?;
                return Err(LinkError::os("add address", address, source));
            }
        }
        for &route in config.routes() {
            if self.routes.contains(&route) {
                continue;
            }
            self.routes.push(route);
            self.save()?;
            if let Err(source) = add_installed(&mut self.backend, &self.interface, route, None) {
                self.routes.retain(|r| *r != route);
                self.save()?;
                return Err(LinkError::os("add route", route, source));
            }
        }
        Ok(())
    }

    fn remove_route(&mut self, route: IpPrefix) -> Result<(), LinkError> {
        match remove_installed(&mut self.backend, &self.interface, route, None) {
            Err(source) if source.kind() != io::ErrorKind::NotFound => {
                return Err(LinkError::os("remove route", route, source));
            }
            _ => {}
        }
        self.routes.retain(|r| *r != route);
        self.save()
    }

    fn remove_address(&mut self, address: IpPrefix) -> Result<(), LinkError> {
        match self.backend.remove_address(&self.interface, address) {
            Err(source) if source.kind() != io::ErrorKind::NotFound => {
                return Err(LinkError::os("remove address", address, source));
            }
            _ => {}
        }
        self.addresses.retain(|a| *a != address);
        self.save()
    }

    /// Bypass routes currently applied.
    #[must_use]
    pub fn bypass(&self) -> &[BypassRoute] {
        &self.bypass
    }

    /// Keeps traffic to `endpoints` out of the tunnel: each gets a host
    /// route through the host's current default gateway of its family,
    /// found with [`Gateway::find`] excluding the tunnel. Replaces the
    /// previous set. An endpoint whose family has no default gateway gets
    /// no route until [`LinkSetup::refresh_bypass`] finds one.
    ///
    /// A host route takes **every** socket's traffic to that address out
    /// of the tunnel, not only the VPN's own. Feed it only addresses this
    /// host's configuration fixes and trusts (a coordinator, a relay the
    /// operator runs), never addresses peers report: a peer that reports a
    /// website's address as its endpoint would pull the user's traffic to
    /// that website out of the tunnel, past any kill switch. Keep the
    /// tunnel's own sockets out of it with
    /// [`SocketBypass`](super::SocketBypass), which exempts sockets rather
    /// than destinations.
    ///
    /// # Errors
    ///
    /// [`LinkError`] when the routing table cannot be read or a route is
    /// refused; the routes before it stay applied and recorded.
    #[expect(
        clippy::unused_async,
        reason = "async like every desktop primitive; the kernel answers inline today"
    )]
    pub async fn set_bypass(&mut self, endpoints: &[IpAddr]) -> Result<(), LinkError> {
        self.bypass_targets = endpoints.to_vec();
        self.bypass_targets.sort_unstable();
        self.bypass_targets.dedup();
        self.reconcile_bypass().map(drop)
    }

    /// Moves the bypass routes to the current default gateways after the
    /// network changed (see [`NetworkMonitor`](super::NetworkMonitor)).
    /// Returns whether a route changed.
    ///
    /// # Errors
    ///
    /// As [`LinkSetup::set_bypass`].
    #[expect(
        clippy::unused_async,
        reason = "async like every desktop primitive; the kernel answers inline today"
    )]
    pub async fn refresh_bypass(&mut self) -> Result<bool, LinkError> {
        self.reconcile_bypass()
    }

    fn reconcile_bypass(&mut self) -> Result<bool, LinkError> {
        let mut gateways: [Option<Option<Gateway>>; 2] = [None, None];
        let mut desired = Vec::with_capacity(self.bypass_targets.len());
        for &target in &self.bypass_targets {
            let family = usize::from(target.is_ipv6());
            if gateways[family].is_none() {
                let found =
                    Gateway::find_with(&mut self.backend, target.is_ipv6(), Some(&self.interface))?;
                if found.is_none() {
                    tracing::warn!(endpoint = %target, "no default gateway for its family; no bypass route");
                }
                gateways[family] = Some(found);
            }
            if let Some(Some(gateway)) = &gateways[family] {
                desired.push(BypassRoute {
                    destination: IpPrefix::host(target),
                    gateway: gateway.clone(),
                });
            }
        }
        let mut changed = false;
        for route in self.bypass.clone() {
            if desired.contains(&route) {
                continue;
            }
            match self.backend.remove_route(
                &route.gateway.interface,
                route.destination,
                route.gateway.address,
            ) {
                Err(source) if source.kind() != io::ErrorKind::NotFound => {
                    return Err(LinkError::os(
                        "remove bypass route",
                        route.destination,
                        source,
                    ));
                }
                _ => {}
            }
            self.bypass.retain(|r| *r != route);
            self.save()?;
            changed = true;
        }
        for route in desired {
            if self.bypass.contains(&route) {
                continue;
            }
            self.bypass.push(route.clone());
            self.save()?;
            if let Err(source) = self.backend.add_route(
                &route.gateway.interface,
                route.destination,
                route.gateway.address,
            ) {
                self.bypass.retain(|r| *r != route);
                self.save()?;
                return Err(LinkError::os("add bypass route", route.destination, source));
            }
            tracing::debug!(endpoint = %route.destination, gateway = %route.gateway, "bypass route added");
            changed = true;
        }
        Ok(changed)
    }

    /// Removes every route and address this setup added. Entries already
    /// gone (the interface was removed) are not errors. Entries that
    /// could not be removed stay in the journal for
    /// [`LinkSetup::recover`].
    ///
    /// # Errors
    ///
    /// The first removal that failed; the others were still attempted.
    #[expect(
        clippy::unused_async,
        reason = "async like every desktop primitive; the kernel answers inline today"
    )]
    pub async fn cleanup(mut self) -> Result<(), LinkError> {
        let mut first = None;
        for route in self.routes.clone().into_iter().rev() {
            if let Err(error) = self.remove_route(route) {
                tracing::warn!(%error, "cannot remove tunnel route");
                first.get_or_insert(error);
            }
        }
        self.bypass_targets.clear();
        if let Err(error) = self.reconcile_bypass() {
            tracing::warn!(%error, "cannot remove bypass routes");
            first.get_or_insert(error);
        }
        for address in self.addresses.clone().into_iter().rev() {
            if let Err(error) = self.remove_address(address) {
                tracing::warn!(%error, "cannot remove tunnel address");
                first.get_or_insert(error);
            }
        }
        if self.addresses.is_empty() && self.routes.is_empty() && self.bypass.is_empty() {
            self.journal
                .remove()
                .map_err(|source| LinkError::journal(&self.journal, source))?;
        }
        first.map_or(Ok(()), Err)
    }

    /// Undoes what the run that wrote `journal` left: when its interface
    /// still exists (same name and index), removes the journal's routes
    /// and addresses from it; then removes the journal. Nothing to do
    /// without a journal.
    ///
    /// # Errors
    ///
    /// [`LinkError`] when the journal cannot be read or removed, or a
    /// removal failed (the journal is then kept).
    #[expect(
        clippy::unused_async,
        reason = "async like every desktop primitive; the kernel answers inline today"
    )]
    pub async fn recover(journal: &Journal) -> Result<Recovered, LinkError> {
        let Some(text) = journal
            .read()
            .map_err(|source| LinkError::journal(journal, source))?
        else {
            return Ok(Recovered::default());
        };
        let record = Record::parse(&text);
        let mut recovered = Recovered::default();
        let alive = record.interface.as_ref().and_then(|(name, index)| {
            Interface::by_name(name)
                .ok()
                .filter(|found| found.index() == *index)
        });
        let mut backend =
            imp::Backend::open().map_err(|source| LinkError::os("open", "", source))?;
        // Bypass routes go through physical interfaces, which outlive the
        // tunnel: they are removed whenever their interface still exists.
        for entry in record.bypass.iter().rev() {
            let Some(interface) = Interface::by_name(&entry.interface)
                .ok()
                .filter(|found| found.index() == entry.index)
            else {
                continue;
            };
            match backend.remove_route(&interface, entry.destination, entry.gateway) {
                Ok(()) => recovered.bypass += 1,
                Err(source) if source.kind() == io::ErrorKind::NotFound => {}
                Err(source) => {
                    return Err(LinkError::os(
                        "remove bypass route",
                        entry.destination,
                        source,
                    ));
                }
            }
        }
        if let Some(interface) = alive {
            for route in record.routes.iter().rev() {
                match remove_installed(&mut backend, &interface, *route, None) {
                    Ok(()) => recovered.routes += 1,
                    Err(source) if source.kind() == io::ErrorKind::NotFound => {}
                    Err(source) => return Err(LinkError::os("remove route", route, source)),
                }
            }
            for address in record.addresses.iter().rev() {
                match backend.remove_address(&interface, *address) {
                    Ok(()) => recovered.addresses += 1,
                    Err(source) if source.kind() == io::ErrorKind::NotFound => {}
                    Err(source) => return Err(LinkError::os("remove address", address, source)),
                }
            }
        }
        journal
            .remove()
            .map_err(|source| LinkError::journal(journal, source))?;
        Ok(recovered)
    }

    fn save(&self) -> Result<(), LinkError> {
        let record = Record {
            interface: Some((self.interface.name().to_owned(), self.interface.index())),
            addresses: self.addresses.clone(),
            routes: self.routes.clone(),
            bypass: self
                .bypass
                .iter()
                .map(|route| BypassRecord {
                    destination: route.destination,
                    gateway: route.gateway.address,
                    index: route.gateway.interface.index(),
                    interface: route.gateway.interface.name().to_owned(),
                })
                .collect(),
        };
        self.journal
            .write(&record.render())
            .map_err(|source| LinkError::journal(&self.journal, source))
    }
}

/// What an update removes, computed against the target configuration.
struct Plan {
    remove_addresses: Vec<IpPrefix>,
    remove_routes: Vec<IpPrefix>,
}

impl Plan {
    fn new(addresses: &[IpPrefix], routes: &[IpPrefix], target: &LinkConfig) -> Self {
        let keep_addresses: BTreeSet<_> = target.addresses().iter().collect();
        let keep_routes: BTreeSet<_> = target.routes().iter().collect();
        Self {
            remove_addresses: addresses
                .iter()
                .filter(|a| !keep_addresses.contains(a))
                .copied()
                .collect(),
            remove_routes: routes
                .iter()
                .filter(|r| !keep_routes.contains(r))
                .copied()
                .collect(),
        }
    }
}

/// The journal's contents.
#[derive(Debug, Default, PartialEq, Eq)]
struct Record {
    interface: Option<(String, u32)>,
    addresses: Vec<IpPrefix>,
    routes: Vec<IpPrefix>,
    bypass: Vec<BypassRecord>,
}

/// A bypass route in the journal: `bypass <prefix> <gateway|-> <index> <name>`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BypassRecord {
    destination: IpPrefix,
    gateway: Option<IpAddr>,
    index: u32,
    interface: String,
}

impl BypassRecord {
    fn parse(value: &str) -> Option<Self> {
        let mut parts = value.splitn(4, ' ');
        let destination = parts.next()?.parse().ok()?;
        let gateway = match parts.next()? {
            "-" => None,
            text => Some(text.parse().ok()?),
        };
        let index = parts.next()?.parse().ok()?;
        let interface = parts.next()?.to_owned();
        Some(Self {
            destination,
            gateway,
            index,
            interface,
        })
    }
}

impl fmt::Display for BypassRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ", self.destination)?;
        match self.gateway {
            Some(gateway) => write!(f, "{gateway}")?,
            None => f.write_str("-")?,
        }
        write!(f, " {} {}", self.index, self.interface)
    }
}

impl Record {
    fn render(&self) -> String {
        let mut text = format!("{JOURNAL_HEADER}\n");
        if let Some((name, index)) = &self.interface {
            let _ = writeln!(text, "interface {index} {name}");
        }
        for address in &self.addresses {
            let _ = writeln!(text, "address {address}");
        }
        for route in &self.routes {
            let _ = writeln!(text, "route {route}");
        }
        for entry in &self.bypass {
            let _ = writeln!(text, "bypass {entry}");
        }
        text
    }

    /// Parses a journal; unknown or malformed lines are skipped, so a
    /// newer or damaged journal still undoes what it can.
    fn parse(text: &str) -> Self {
        let mut record = Self::default();
        let Some(entries) = Entries::parse(text, JOURNAL_HEADER) else {
            return record;
        };
        for (key, value) in entries {
            match key {
                "interface" => {
                    record.interface = value
                        .split_once(' ')
                        .and_then(|(index, name)| Some((name.to_owned(), index.parse().ok()?)));
                }
                "address" => record.addresses.extend(value.parse::<IpPrefix>().ok()),
                "route" => record.routes.extend(value.parse::<IpPrefix>().ok()),
                "bypass" => record.bypass.extend(BypassRecord::parse(value)),
                _ => {}
            }
        }
        record
    }
}

/// Why the interface could not be configured.
#[derive(Debug)]
#[non_exhaustive]
pub enum LinkError {
    /// The OS refused a change (usually missing privileges).
    Os {
        /// What was being done.
        op: &'static str,
        /// The address, route or interface concerned.
        target: String,
        /// Cause.
        source: io::Error,
    },
    /// The journal could not be read, written or removed.
    Journal {
        /// The journal file.
        path: PathBuf,
        /// Cause.
        source: io::Error,
    },
    /// The configuration asked for something that cannot be set up.
    Config {
        /// What is wrong with it.
        reason: &'static str,
    },
}

impl LinkError {
    pub(crate) fn os(op: &'static str, target: impl fmt::Display, source: io::Error) -> Self {
        Self::Os {
            op,
            target: target.to_string(),
            source,
        }
    }

    pub(crate) fn journal(journal: &Journal, source: io::Error) -> Self {
        Self::Journal {
            path: journal.path().to_owned(),
            source,
        }
    }
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Os { op, target, .. } if target.is_empty() => write!(f, "{op} failed"),
            Self::Os { op, target, .. } => write!(f, "{op} {target} failed"),
            Self::Journal { path, .. } => write!(f, "link journal {} failed", path.display()),
            Self::Config { reason } => write!(f, "invalid configuration: {reason}"),
        }
    }
}

impl std::error::Error for LinkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Os { source, .. } | Self::Journal { source, .. } => Some(source),
            Self::Config { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefix(text: &str) -> IpPrefix {
        text.parse().unwrap()
    }

    #[test]
    fn config_dedupes_and_truncates_routes() {
        let config = LinkConfig::default()
            .address(prefix("100.64.0.7/32"))
            .address(prefix("100.64.0.7/32"))
            .route(prefix("100.64.9.9/10"))
            .route(prefix("100.64.0.0/10"));
        assert_eq!(config.addresses(), &[prefix("100.64.0.7/32")]);
        assert_eq!(config.routes(), &[prefix("100.64.0.0/10")]);
    }

    #[test]
    fn plan_removes_what_the_target_drops() {
        let target = LinkConfig::default()
            .address(prefix("fd00::1/128"))
            .route(prefix("fd00::/48"));
        let plan = Plan::new(
            &[prefix("fd00::1/128"), prefix("100.64.0.1/32")],
            &[prefix("fd00::/48"), prefix("100.64.0.0/10")],
            &target,
        );
        assert_eq!(plan.remove_addresses, vec![prefix("100.64.0.1/32")]);
        assert_eq!(plan.remove_routes, vec![prefix("100.64.0.0/10")]);
    }

    #[test]
    fn picks_the_best_default_and_splits_default_routes() {
        let route = |index, metric| DefaultRoute {
            index,
            gateway: None,
            metric,
        };
        let routes = [route(5, 50), route(2, 600), route(7, 10)];
        assert_eq!(best_default(&routes, Some(7)).map(|r| r.index), Some(5));
        assert_eq!(best_default(&routes, None).map(|r| r.index), Some(7));
        assert_eq!(best_default(&[route(7, 0)], Some(7)), None);
        assert_eq!(
            installed(prefix("0.0.0.0/0")),
            vec![prefix("0.0.0.0/1"), prefix("128.0.0.0/1")]
        );
        assert_eq!(installed(prefix("::/0"))[1], prefix("8000::/1"));
        assert_eq!(installed(prefix("10.0.0.0/8")), vec![prefix("10.0.0.0/8")]);
    }

    #[test]
    fn journal_records_roundtrip() {
        let record = Record {
            interface: Some(("acme 0".to_owned(), 7)),
            addresses: vec![prefix("100.64.0.7/32"), prefix("fd00::7/128")],
            routes: vec![prefix("100.64.0.0/10")],
            bypass: vec![
                BypassRecord {
                    destination: prefix("198.51.100.7/32"),
                    gateway: Some("192.0.2.1".parse().unwrap()),
                    index: 2,
                    interface: "Wi-Fi 2".to_owned(),
                },
                BypassRecord {
                    destination: prefix("2001:db8::7/128"),
                    gateway: None,
                    index: 3,
                    interface: "ppp0".to_owned(),
                },
            ],
        };
        let text = record.render();
        assert!(text.starts_with(JOURNAL_HEADER));
        assert_eq!(Record::parse(&text), record);
        let damaged = format!("{text}route nonsense\nfuture key\n");
        assert_eq!(Record::parse(&damaged), record);
        assert_eq!(Record::parse("other format\n"), Record::default());
    }
}
