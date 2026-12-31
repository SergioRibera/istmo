//! Routing DNS names to a resolver the app runs (usually a stub on the
//! tunnel interface): split DNS for given domains, optionally every name.
//!
//! The backend is picked at run time from how the host manages its
//! resolver ([`SystemDns::detect`]):
//!
//! | OS | Backend | Split DNS | Port other than 53 |
//! | -- | ------- | --------- | ------------------ |
//! | Linux | [`DnsBackend::SystemdResolved`] (`/etc/resolv.conf` points at its stub) | yes, routing domains per link | yes (`SetLinkDNSEx`) |
//! | Linux | [`DnsBackend::NetworkManager`] (writes `/etc/resolv.conf` itself, dnsmasq or plain) | with its dnsmasq plugin; plain mode lists servers only | no |
//! | Linux | [`DnsBackend::Openresolv`] / [`DnsBackend::DebianResolvconf`] | no | no |
//! | Linux | [`DnsBackend::ResolvConfFile`] (nobody manages the file) | no | no |
//! | macOS | [`DnsBackend::MacSystemConfiguration`] | yes, `/etc/resolver/<domain>` | yes |
//! | Windows | [`DnsBackend::WindowsNrpt`] | yes, NRPT rules | no |
//!
//! Where a backend cannot split, [`SplitFallback`] decides: refuse
//! ([`DnsError::SplitUnsupported`], the default) or make the resolver the
//! default for every name, in which case it must forward names outside its
//! domains to [`SystemDns::upstreams`].
//!
//! [`DnsRouting::search_domain`] also completes short names (`laptop` for
//! `laptop.acme.internal`): through the backend on Linux, a resolver file
//! on macOS and the tunnel adapter's `SearchList` on Windows, which ignores
//! it when a policy sets a search list for the whole computer.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "windows", test))]
mod nrpt;
#[cfg(any(target_os = "macos", test))]
mod resolver_files;
#[cfg(target_os = "windows")]
mod windows;

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;

#[cfg(target_os = "linux")]
use linux as imp;
#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(target_os = "windows")]
use windows as imp;

use super::journal::Entries;
use super::{Interface, Journal};

const JOURNAL_HEADER: &str = "istmo-vpn dns v1";

/// What the system resolver must send to the app's resolver.
///
/// ```
/// use istmo_vpn::desktop::DnsRouting;
///
/// let routing = DnsRouting::new("100.100.100.100:53".parse().unwrap())
///     .domain("acme.internal")
///     .domain("64.100.in-addr.arpa");
/// assert_eq!(routing.domains().len(), 2);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsRouting {
    resolver: SocketAddr,
    domains: Vec<String>,
    search: Vec<String>,
    default_route: bool,
    fallback: SplitFallback,
}

/// What to do when the host's resolver cannot route single domains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SplitFallback {
    /// Fail with [`DnsError::SplitUnsupported`].
    #[default]
    Refuse,
    /// Make the resolver the default for every name; it must forward the
    /// rest to [`SystemDns::upstreams`].
    DefaultRoute,
}

impl DnsRouting {
    /// Routing to the resolver at `resolver`, for no domain yet.
    #[must_use]
    pub const fn new(resolver: SocketAddr) -> Self {
        Self {
            resolver,
            domains: Vec::new(),
            search: Vec::new(),
            default_route: false,
            fallback: SplitFallback::Refuse,
        }
    }

    /// Routes names under `domain` (and the domain itself) to the
    /// resolver. Case and a trailing dot are normalized; reverse zones
    /// (`64.100.in-addr.arpa`, `…ip6.arpa`) work like any domain.
    #[must_use]
    pub fn domain(mut self, domain: impl AsRef<str>) -> Self {
        let domain = normalize_domain(domain.as_ref());
        if !self.domains.contains(&domain) {
            self.domains.push(domain);
        }
        self
    }

    /// [`DnsRouting::domain`] for each of `domains`.
    #[must_use]
    pub fn domains_from<I, S>(self, domains: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        domains.into_iter().fold(self, Self::domain)
    }

    /// [`DnsRouting::domain`], and names without a dot are also looked up
    /// under `domain`: `laptop` finds `laptop.acme.internal`. The search
    /// domains of the system are kept.
    #[must_use]
    pub fn search_domain(self, domain: impl AsRef<str>) -> Self {
        let domain = normalize_domain(domain.as_ref());
        let mut routing = self.domain(&domain);
        if !routing.search.contains(&domain) {
            routing.search.push(domain);
        }
        routing
    }

    /// Also send every other name to the resolver (it becomes the system's
    /// default resolver while applied).
    #[must_use]
    pub const fn default_route(mut self, default_route: bool) -> Self {
        self.default_route = default_route;
        self
    }

    /// Behaviour on hosts that cannot split.
    #[must_use]
    pub const fn split_fallback(mut self, fallback: SplitFallback) -> Self {
        self.fallback = fallback;
        self
    }

    /// The resolver.
    #[must_use]
    pub const fn resolver(&self) -> SocketAddr {
        self.resolver
    }

    /// The routed domains, normalized, without a trailing dot.
    #[must_use]
    pub fn domains(&self) -> &[String] {
        &self.domains
    }

    /// The routed domains that also complete short names.
    #[must_use]
    pub fn search_domains(&self) -> &[String] {
        &self.search
    }

    /// Whether every name goes to the resolver.
    #[must_use]
    pub const fn is_default_route(&self) -> bool {
        self.default_route
    }

    /// Checks the routing against what `backend` can do, returning the
    /// routing it will apply (default route turned on by
    /// [`SplitFallback::DefaultRoute`]).
    fn for_backend(&self, backend: DnsBackend) -> Result<Self, DnsError> {
        for domain in &self.domains {
            if !valid_domain(domain) {
                return Err(DnsError::InvalidDomain(domain.clone()));
            }
        }
        if self.resolver.port() != 53 && !backend.supports_port() {
            return Err(DnsError::PortUnsupported {
                backend,
                port: self.resolver.port(),
            });
        }
        let needs_split = !self.default_route && !self.domains.is_empty();
        if needs_split && !backend.supports_split() {
            return match self.fallback {
                SplitFallback::Refuse => Err(DnsError::SplitUnsupported { backend }),
                SplitFallback::DefaultRoute => {
                    tracing::info!(
                        %backend,
                        "the system resolver cannot route single domains; the resolver becomes the default"
                    );
                    Ok(self.clone().default_route(true))
                }
            };
        }
        Ok(self.clone())
    }
}

fn normalize_domain(domain: &str) -> String {
    domain.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// A DNS name of 1–253 bytes in labels of 1–63 letters, digits, `-` or
/// `_`, without the root.
fn valid_domain(domain: &str) -> bool {
    !domain.is_empty()
        && domain.len() <= 253
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

/// Who the host's resolver is configured through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DnsBackend {
    /// systemd-resolved over D-Bus, per link.
    SystemdResolved,
    /// `NetworkManager` over D-Bus, on the tunnel's device.
    NetworkManager,
    /// openresolv's `resolvconf`.
    Openresolv,
    /// Debian's `resolvconf` (`/run/resolvconf`).
    DebianResolvconf,
    /// `/etc/resolv.conf` rewritten in place, restored afterwards.
    ResolvConfFile,
    /// macOS: `/etc/resolver/<domain>` files for split DNS, the
    /// `SystemConfiguration` dynamic store for the default resolver.
    MacSystemConfiguration,
    /// Windows: Name Resolution Policy Table rules, and the tunnel
    /// adapter's name servers.
    WindowsNrpt,
}

impl DnsBackend {
    /// Whether single domains can be routed to the resolver.
    #[must_use]
    pub const fn supports_split(self) -> bool {
        matches!(
            self,
            Self::SystemdResolved
                | Self::NetworkManager
                | Self::MacSystemConfiguration
                | Self::WindowsNrpt
        )
    }

    /// Whether the resolver may listen on a port other than 53.
    #[must_use]
    pub const fn supports_port(self) -> bool {
        matches!(self, Self::SystemdResolved | Self::MacSystemConfiguration)
    }

    const fn key(self) -> &'static str {
        match self {
            Self::SystemdResolved => "systemd-resolved",
            Self::NetworkManager => "networkmanager",
            Self::Openresolv => "openresolv",
            Self::DebianResolvconf => "debian-resolvconf",
            Self::ResolvConfFile => "resolv-conf",
            Self::MacSystemConfiguration => "macos",
            Self::WindowsNrpt => "nrpt",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        [
            Self::SystemdResolved,
            Self::NetworkManager,
            Self::Openresolv,
            Self::DebianResolvconf,
            Self::ResolvConfFile,
            Self::MacSystemConfiguration,
            Self::WindowsNrpt,
        ]
        .into_iter()
        .find(|backend| backend.key() == key)
    }
}

impl fmt::Display for DnsBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SystemdResolved => "systemd-resolved",
            Self::NetworkManager => "NetworkManager",
            Self::Openresolv => "openresolv",
            Self::DebianResolvconf => "Debian resolvconf",
            Self::ResolvConfFile => "/etc/resolv.conf",
            Self::MacSystemConfiguration => "macOS SystemConfiguration",
            Self::WindowsNrpt => "Windows NRPT",
        })
    }
}

/// The routing applied to the system resolver, undone by
/// [`SystemDns::revert`].
#[derive(Debug)]
pub struct SystemDns {
    backend: DnsBackend,
    interface: Interface,
    routing: DnsRouting,
    journal: Journal,
    applied: imp::Applied,
}

impl SystemDns {
    /// The backend this host would use, with the reason for it in the
    /// logs.
    ///
    /// # Errors
    ///
    /// [`DnsError::NoBackend`] when the host's resolver setup cannot be
    /// changed by any backend (for example a read-only
    /// `/etc/resolv.conf` nobody manages).
    pub async fn detect() -> Result<DnsBackend, DnsError> {
        imp::detect().await
    }

    /// Detects the backend and applies `routing` for `interface`, after
    /// undoing whatever a previous run left in `journal`.
    ///
    /// # Errors
    ///
    /// [`DnsError`] when no backend fits, the routing asks for what the
    /// backend cannot do, or the change is refused. What was applied
    /// before the failure is undone.
    pub async fn apply(
        interface: &Interface,
        routing: &DnsRouting,
        journal: Journal,
    ) -> Result<Self, DnsError> {
        Self::recover_quietly(&journal).await;
        let backend = imp::detect().await?;
        Self::apply_prepared(backend, interface, routing, journal).await
    }

    /// [`SystemDns::apply`] with `backend` instead of the detected one.
    ///
    /// # Errors
    ///
    /// As [`SystemDns::apply`]; [`DnsError::NoBackend`] for a backend of
    /// another OS.
    pub async fn apply_with(
        backend: DnsBackend,
        interface: &Interface,
        routing: &DnsRouting,
        journal: Journal,
    ) -> Result<Self, DnsError> {
        Self::recover_quietly(&journal).await;
        Self::apply_prepared(backend, interface, routing, journal).await
    }

    async fn apply_prepared(
        backend: DnsBackend,
        interface: &Interface,
        routing: &DnsRouting,
        journal: Journal,
    ) -> Result<Self, DnsError> {
        let routing = routing.for_backend(backend)?;
        let mut record = Record::new(backend, interface);
        let applied = imp::apply(backend, interface, &routing, &journal, &mut record).await?;
        tracing::info!(
            %backend,
            interface = %interface,
            domains = routing.domains().len(),
            default_route = routing.is_default_route(),
            "system DNS routed to {}",
            routing.resolver()
        );
        Ok(Self {
            backend,
            interface: interface.clone(),
            routing,
            journal,
            applied,
        })
    }

    async fn recover_quietly(journal: &Journal) {
        match Self::recover(journal).await {
            Ok(true) => tracing::info!("undid the DNS configuration a previous run left"),
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "cannot undo the previous run's DNS journal"),
        }
    }

    /// The backend in use.
    #[must_use]
    pub const fn backend(&self) -> DnsBackend {
        self.backend
    }

    /// The routing in effect (with the default route turned on when
    /// [`SplitFallback::DefaultRoute`] applied).
    #[must_use]
    pub const fn routing(&self) -> &DnsRouting {
        &self.routing
    }

    /// Replaces the routing in place.
    ///
    /// # Errors
    ///
    /// As [`SystemDns::apply`]; on failure the previous routing may be
    /// partly replaced, and [`SystemDns::revert`] still undoes everything.
    pub async fn update(&mut self, routing: &DnsRouting) -> Result<(), DnsError> {
        let routing = routing.for_backend(self.backend)?;
        let mut record = Record::new(self.backend, &self.interface);
        imp::revert(self.backend, &self.interface, &mut self.applied).await?;
        self.applied = imp::apply(
            self.backend,
            &self.interface,
            &routing,
            &self.journal,
            &mut record,
        )
        .await?;
        self.routing = routing;
        Ok(())
    }

    /// Checks that the system still routes as applied and re-applies when
    /// something else changed it: a DHCP renewal rewriting
    /// `/etc/resolv.conf` or the macOS primary service's DNS, a
    /// `NetworkManager` reconfiguration, an administrator removing NRPT
    /// rules. Call it after every [`DnsWatcher`] or
    /// [`NetworkMonitor`](super::NetworkMonitor) event.
    ///
    /// # Errors
    ///
    /// As [`SystemDns::update`].
    pub async fn enforce(&mut self) -> Result<Enforcement, DnsError> {
        let state =
            imp::intact(self.backend, &self.interface, &self.routing, &self.applied).await?;
        if state == Some(true) {
            return Ok(Enforcement::Intact);
        }
        let routing = self.routing.clone();
        self.update(&routing).await?;
        Ok(if state.is_none() {
            Enforcement::Reasserted
        } else {
            tracing::info!(backend = %self.backend, "system DNS was changed by something else; re-applied");
            Enforcement::Restored
        })
    }

    /// Notifications of changes to the system resolver configuration this
    /// backend writes, to call [`SystemDns::enforce`] on.
    ///
    /// # Errors
    ///
    /// The OS refused the subscription.
    pub fn watch(&self) -> io::Result<DnsWatcher> {
        Ok(DnsWatcher {
            inner: imp::Watcher::new()?,
        })
    }

    /// The resolvers the system used for names outside the routed domains
    /// (other links' servers, or those in effect before the resolver
    /// became the default), without the app's resolver: where it forwards
    /// what it does not answer itself.
    ///
    /// # Errors
    ///
    /// [`DnsError::Backend`] when the backend cannot be queried.
    pub async fn upstreams(&self) -> Result<Vec<SocketAddr>, DnsError> {
        let mut servers = imp::upstreams(self.backend, &self.interface, &self.applied).await?;
        servers.retain(|server| server.ip() != self.routing.resolver().ip());
        servers.dedup();
        Ok(servers)
    }

    /// Makes the system forget the answers it keeps, for when what the
    /// app's resolver answers changed: `systemd-resolved`, the macOS
    /// resolver and the Windows DNS Client. `Ok(false)` where the backend
    /// has no cache of its own to empty. Programs with a cache of their own,
    /// such as browsers, keep it.
    ///
    /// # Errors
    ///
    /// [`DnsError::Backend`] when the system refused.
    pub async fn flush(&self) -> Result<bool, DnsError> {
        let flushed = imp::flush(&self.applied).await?;
        tracing::debug!(backend = %self.backend, flushed, "system DNS cache");
        Ok(flushed)
    }

    /// Undoes the routing and removes the journal.
    ///
    /// # Errors
    ///
    /// [`DnsError`] when undoing failed; the journal is then kept for
    /// [`SystemDns::recover`].
    pub async fn revert(mut self) -> Result<(), DnsError> {
        imp::revert(self.backend, &self.interface, &mut self.applied).await?;
        self.journal
            .remove()
            .map_err(|source| DnsError::journal(&self.journal, source))?;
        tracing::info!(backend = %self.backend, "system DNS restored");
        Ok(())
    }

    /// Undoes what the run that wrote `journal` left and removes the
    /// journal. `Ok(false)` when there was no journal.
    ///
    /// # Errors
    ///
    /// [`DnsError`] when the journal cannot be read or undoing failed.
    pub async fn recover(journal: &Journal) -> Result<bool, DnsError> {
        let Some(text) = journal
            .read()
            .map_err(|source| DnsError::journal(journal, source))?
        else {
            return Ok(false);
        };
        if let Some(record) = Record::parse(&text) {
            imp::recover(&record, journal).await?;
        }
        journal
            .remove()
            .map_err(|source| DnsError::journal(journal, source))?;
        Ok(true)
    }
}

/// What [`SystemDns::enforce`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Enforcement {
    /// The routing was in place.
    Intact,
    /// Something else had changed it; it was applied again.
    Restored,
    /// The backend cannot be queried (systemd-resolved), so the routing was
    /// sent again.
    Reasserted,
}

/// Changes to the system resolver configuration:
///
/// | OS | Source |
/// | -- | ------ |
/// | Linux | inotify on `/etc/resolv.conf` and the file it links to |
/// | macOS | `SystemConfiguration` notifications for every service's DNS and the global DNS and IPv4 state |
/// | Windows | registry notifications on the DNS Client parameters (NRPT included) and the TCP/IP interfaces |
///
/// Writes of this process are reported too; [`SystemDns::enforce`] then
/// finds the routing intact.
///
/// ```no_run
/// # async fn run(mut dns: istmo_vpn::desktop::SystemDns) -> Result<(), Box<dyn std::error::Error>> {
/// let mut watcher = dns.watch()?;
/// loop {
///     watcher.changed().await?;
///     dns.enforce().await?;
/// }
/// # }
/// ```
pub struct DnsWatcher {
    inner: imp::Watcher,
}

impl fmt::Debug for DnsWatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DnsWatcher").finish_non_exhaustive()
    }
}

impl DnsWatcher {
    /// Waits for the next change.
    ///
    /// # Errors
    ///
    /// The subscription failed.
    pub async fn changed(&mut self) -> io::Result<()> {
        self.inner.changed().await
    }
}

/// The DNS journal: the backend, the interface and backend entries in the
/// order they were made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Record {
    pub(crate) backend: DnsBackend,
    pub(crate) interface_index: u32,
    pub(crate) interface_name: String,
    pub(crate) entries: Vec<(String, String)>,
}

impl Record {
    fn new(backend: DnsBackend, interface: &Interface) -> Self {
        Self {
            backend,
            interface_index: interface.index(),
            interface_name: interface.name().to_owned(),
            entries: Vec::new(),
        }
    }

    /// Adds an entry and writes the journal, before the change is made.
    pub(crate) fn push(
        &mut self,
        journal: &Journal,
        key: &str,
        value: impl fmt::Display,
    ) -> Result<(), DnsError> {
        self.entries.push((key.to_owned(), value.to_string()));
        journal
            .write(&self.render())
            .map_err(|source| DnsError::journal(journal, source))
    }

    /// Values of entries named `key`, in order.
    pub(crate) fn values<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.entries
            .iter()
            .filter(move |(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn render(&self) -> String {
        let mut text = format!(
            "{JOURNAL_HEADER}\nbackend {}\ninterface {} {}\n",
            self.backend.key(),
            self.interface_index,
            self.interface_name
        );
        for (key, value) in &self.entries {
            text.push_str(key);
            text.push(' ');
            text.push_str(value);
            text.push('\n');
        }
        text
    }

    fn parse(text: &str) -> Option<Self> {
        let mut backend = None;
        let mut interface = None;
        let mut entries = Vec::new();
        for (key, value) in Entries::parse(text, JOURNAL_HEADER)? {
            match key {
                "backend" => backend = DnsBackend::from_key(value),
                "interface" => {
                    interface = value
                        .split_once(' ')
                        .and_then(|(index, name)| Some((index.parse().ok()?, name.to_owned())));
                }
                _ => entries.push((key.to_owned(), value.to_owned())),
            }
        }
        let (interface_index, interface_name) = interface?;
        Some(Self {
            backend: backend?,
            interface_index,
            interface_name,
            entries,
        })
    }
}

/// Why system DNS could not be configured.
#[derive(Debug)]
#[non_exhaustive]
pub enum DnsError {
    /// No backend can change this host's resolver.
    NoBackend {
        /// What detection found.
        reason: String,
    },
    /// The backend cannot route single domains and
    /// [`SplitFallback::Refuse`] is set.
    SplitUnsupported {
        /// The backend.
        backend: DnsBackend,
    },
    /// The backend only reaches resolvers on port 53.
    PortUnsupported {
        /// The backend.
        backend: DnsBackend,
        /// The port asked for.
        port: u16,
    },
    /// A routed domain is not a valid DNS name.
    InvalidDomain(String),
    /// The backend refused a change or could not be queried.
    Backend {
        /// The backend.
        backend: DnsBackend,
        /// What was being done.
        op: &'static str,
        /// Cause.
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    /// The journal could not be read, written or removed.
    Journal {
        /// The journal file.
        path: PathBuf,
        /// Cause.
        source: io::Error,
    },
}

impl DnsError {
    pub(crate) fn backend(
        backend: DnsBackend,
        op: &'static str,
        source: impl Into<Box<dyn std::error::Error + Send + Sync>>,
    ) -> Self {
        Self::Backend {
            backend,
            op,
            source: source.into(),
        }
    }

    fn journal(journal: &Journal, source: io::Error) -> Self {
        Self::Journal {
            path: journal.path().to_owned(),
            source,
        }
    }
}

impl fmt::Display for DnsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoBackend { reason } => write!(f, "no way to configure system DNS: {reason}"),
            Self::SplitUnsupported { backend } => write!(
                f,
                "{backend} cannot route single domains; enable systemd-resolved or NetworkManager's dnsmasq plugin, or allow the resolver to become the default (SplitFallback::DefaultRoute)"
            ),
            Self::PortUnsupported { backend, port } => {
                write!(f, "{backend} only reaches resolvers on port 53, not {port}")
            }
            Self::InvalidDomain(domain) => write!(f, "invalid DNS domain {domain:?}"),
            Self::Backend { backend, op, .. } => write!(f, "{backend}: {op} failed"),
            Self::Journal { path, .. } => write!(f, "DNS journal {} failed", path.display()),
        }
    }
}

impl std::error::Error for DnsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Backend { source, .. } => Some(source.as_ref()),
            Self::Journal { source, .. } => Some(source),
            Self::NoBackend { .. }
            | Self::SplitUnsupported { .. }
            | Self::PortUnsupported { .. }
            | Self::InvalidDomain(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routing() -> DnsRouting {
        DnsRouting::new("100.100.100.100:53".parse().unwrap())
            .domain("Acme.Internal.")
            .domain("acme.internal")
            .domain("64.100.in-addr.arpa")
    }

    #[test]
    fn normalizes_and_validates_domains() {
        assert_eq!(
            routing().domains(),
            &["acme.internal", "64.100.in-addr.arpa"]
        );
        assert!(valid_domain("a-b_c.example"));
        assert!(!valid_domain("a..b"));
        assert!(!valid_domain("bad domain"));
        assert!(matches!(
            DnsRouting::new("1.1.1.1:53".parse().unwrap())
                .domain(".")
                .for_backend(DnsBackend::SystemdResolved),
            Err(DnsError::InvalidDomain(_))
        ));
    }

    #[test]
    fn checks_capabilities_and_falls_back() {
        assert!(routing().for_backend(DnsBackend::SystemdResolved).is_ok());
        assert!(matches!(
            routing().for_backend(DnsBackend::ResolvConfFile),
            Err(DnsError::SplitUnsupported { .. })
        ));
        let promoted = routing()
            .split_fallback(SplitFallback::DefaultRoute)
            .for_backend(DnsBackend::Openresolv)
            .unwrap();
        assert!(promoted.is_default_route());
        let default_only = DnsRouting::new("10.0.0.1:53".parse().unwrap()).default_route(true);
        assert!(default_only.for_backend(DnsBackend::ResolvConfFile).is_ok());
        let odd_port = DnsRouting::new("10.0.0.1:5353".parse().unwrap()).default_route(true);
        assert!(matches!(
            odd_port.for_backend(DnsBackend::WindowsNrpt),
            Err(DnsError::PortUnsupported { port: 5353, .. })
        ));
        assert!(
            odd_port
                .for_backend(DnsBackend::MacSystemConfiguration)
                .is_ok()
        );
    }

    #[test]
    fn journal_records_roundtrip() {
        let mut record = Record {
            backend: DnsBackend::WindowsNrpt,
            interface_index: 12,
            interface_name: "acme mesh".to_owned(),
            entries: Vec::new(),
        };
        record
            .entries
            .push(("rule".to_owned(), "{abc} with spaces".to_owned()));
        record.entries.push(("rule".to_owned(), "{def}".to_owned()));
        let parsed = Record::parse(&record.render()).unwrap();
        assert_eq!(parsed, record);
        assert_eq!(
            parsed.values("rule").collect::<Vec<_>>(),
            ["{abc} with spaces", "{def}"]
        );
        assert!(Record::parse("istmo-vpn dns v1\nbackend nope\ninterface 1 x\n").is_none());
    }
}
