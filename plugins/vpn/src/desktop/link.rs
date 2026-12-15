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
mod darwin_msg;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use std::collections::BTreeSet;
use std::fmt::{self, Write as _};
use std::io;
use std::path::PathBuf;

#[cfg(target_os = "linux")]
use linux as imp;
#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(target_os = "windows")]
use windows as imp;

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
    /// Routes removed.
    pub routes: usize,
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
            if let Err(source) = self.backend.add_route(&self.interface, route) {
                self.routes.retain(|r| *r != route);
                self.save()?;
                return Err(LinkError::os("add route", route, source));
            }
        }
        Ok(())
    }

    fn remove_route(&mut self, route: IpPrefix) -> Result<(), LinkError> {
        match self.backend.remove_route(&self.interface, route) {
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
        for address in self.addresses.clone().into_iter().rev() {
            if let Err(error) = self.remove_address(address) {
                tracing::warn!(%error, "cannot remove tunnel address");
                first.get_or_insert(error);
            }
        }
        if self.addresses.is_empty() && self.routes.is_empty() {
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
        if let Some(interface) = alive {
            let mut backend =
                imp::Backend::open().map_err(|source| LinkError::os("open", "", source))?;
            for route in record.routes.iter().rev() {
                match backend.remove_route(&interface, *route) {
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
}

impl LinkError {
    fn os(op: &'static str, target: impl fmt::Display, source: io::Error) -> Self {
        Self::Os {
            op,
            target: target.to_string(),
            source,
        }
    }

    fn journal(journal: &Journal, source: io::Error) -> Self {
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
        }
    }
}

impl std::error::Error for LinkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Os { source, .. } | Self::Journal { source, .. } => Some(source),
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
    fn journal_records_roundtrip() {
        let record = Record {
            interface: Some(("acme 0".to_owned(), 7)),
            addresses: vec![prefix("100.64.0.7/32"), prefix("fd00::7/128")],
            routes: vec![prefix("100.64.0.0/10")],
        };
        let text = record.render();
        assert!(text.starts_with(JOURNAL_HEADER));
        assert_eq!(Record::parse(&text), record);
        let damaged = format!("{text}route nonsense\nfuture key\n");
        assert_eq!(Record::parse(&damaged), record);
        assert_eq!(Record::parse("other format\n"), Record::default());
    }
}
