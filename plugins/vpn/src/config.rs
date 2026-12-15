//! Wire types of the tunnel-side [`Tunnel`](crate::Tunnel) contract and
//! the validated [`TunnelConfig`] builder.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use istmo_core::IstmoError;
use istmo_macros::message;

mod proxy;

pub use proxy::{ProxyConfig, ProxyCredentials, ProxyMode, ProxyServer, ProxyServers};

/// Smallest MTU an IPv4-only tunnel accepts (RFC 791).
const MIN_MTU_V4: u16 = 576;
/// Smallest MTU once the tunnel carries IPv6 (RFC 8200).
const MIN_MTU_V6: u16 = 1280;
/// MTU of [`TunnelConfigBuilder`] unless set: valid for IPv4 and IPv6.
const DEFAULT_MTU: u16 = 1280;

/// An IPv4 or IPv6 address on the wire: 4 or 16 octets in network order,
/// as Android `InetAddress.getByAddress` and iOS `IPv4Address(Data)` /
/// `IPv6Address(Data)` take them.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IpAddress {
    octets: Vec<u8>,
}

impl IpAddress {
    /// The address, or `None` when the octets are neither 4 nor 16 long
    /// (only a hand-built or foreign payload can do that).
    #[must_use]
    pub fn ip(&self) -> Option<IpAddr> {
        if let Ok(v4) = <[u8; 4]>::try_from(self.octets.as_slice()) {
            return Some(IpAddr::V4(Ipv4Addr::from(v4)));
        }
        <[u8; 16]>::try_from(self.octets.as_slice())
            .ok()
            .map(|v6| IpAddr::V6(Ipv6Addr::from(v6)))
    }
}

impl From<IpAddr> for IpAddress {
    fn from(ip: IpAddr) -> Self {
        let octets = match ip {
            IpAddr::V4(v4) => v4.octets().to_vec(),
            IpAddr::V6(v6) => v6.octets().to_vec(),
        };
        Self { octets }
    }
}

impl From<Ipv4Addr> for IpAddress {
    fn from(ip: Ipv4Addr) -> Self {
        Self::from(IpAddr::V4(ip))
    }
}

impl From<Ipv6Addr> for IpAddress {
    fn from(ip: Ipv6Addr) -> Self {
        Self::from(IpAddr::V6(ip))
    }
}

/// An address with a prefix length: an interface address
/// (`100.64.0.7/32`, `fd7a::7/128`) or a route (`0.0.0.0/0`).
///
/// Built through [`IpNet::new`] or [`str::parse`], so the prefix always
/// fits the family.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IpNet {
    address: IpAddress,
    prefix: u8,
}

impl IpNet {
    /// `address/prefix`.
    ///
    /// # Errors
    /// [`ConfigError::PrefixTooLong`] when `prefix` exceeds 32 (IPv4) or
    /// 128 (IPv6).
    pub fn new(address: IpAddr, prefix: u8) -> Result<Self, ConfigError> {
        let max = match address {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        if prefix > max {
            return Err(ConfigError::PrefixTooLong { address, prefix });
        }
        Ok(Self {
            address: address.into(),
            prefix,
        })
    }

    /// The IPv4 default route `0.0.0.0/0` (full tunnel, exit node).
    #[must_use]
    pub fn default_v4() -> Self {
        Self {
            address: Ipv4Addr::UNSPECIFIED.into(),
            prefix: 0,
        }
    }

    /// The IPv6 default route `::/0` (full tunnel, exit node).
    #[must_use]
    pub fn default_v6() -> Self {
        Self {
            address: Ipv6Addr::UNSPECIFIED.into(),
            prefix: 0,
        }
    }

    /// The address part, `None` only for a malformed foreign payload.
    #[must_use]
    pub fn ip(&self) -> Option<IpAddr> {
        self.address.ip()
    }

    #[must_use]
    pub const fn prefix(&self) -> u8 {
        self.prefix
    }

    const fn is_v6_len(&self) -> bool {
        self.address.octets.len() == 16
    }
}

impl FromStr for IpNet {
    type Err = ConfigError;

    /// `"10.0.0.0/8"`, `"fd7a::/48"`; a bare address is a host route
    /// (`/32`, `/128`).
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = || ConfigError::InvalidNet(s.to_owned());
        let (addr, prefix) = match s.split_once('/') {
            Some((addr, prefix)) => (addr, Some(prefix)),
            None => (s, None),
        };
        let address: IpAddr = addr.parse().map_err(|_| invalid())?;
        let prefix = match (prefix, address) {
            (Some(p), _) => p.parse().map_err(|_| invalid())?,
            (None, IpAddr::V4(_)) => 32,
            (None, IpAddr::V6(_)) => 128,
        };
        Self::new(address, prefix)
    }
}

impl fmt::Display for IpNet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.ip() {
            Some(ip) => write!(f, "{ip}/{}", self.prefix),
            None => write!(f, "<invalid>/{}", self.prefix),
        }
    }
}

/// Resolvers the tunnel installs.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DnsConfig {
    /// Resolver addresses, usually the app's own stub inside the tunnel.
    pub servers: Vec<IpAddress>,
    /// Suffixes appended to single-label names (`corp.example`).
    pub search_domains: Vec<String>,
    /// Split DNS (iOS `matchDomains`): only names under these domains use
    /// `servers`; empty sends every query to them. Android cannot split
    /// and always sends every query to `servers`, so a resolver that must
    /// split there forwards the other names itself.
    pub match_domains: Vec<String>,
    /// iOS `matchDomainsNoSearch`: keep [`Self::match_domains`] out of the
    /// system search list. Ignored on Android, which has no match domains.
    pub match_domains_no_search: bool,
    /// How the system reaches `servers`.
    pub transport: DnsTransport,
}

impl DnsConfig {
    /// Resolve every name through `servers`, over plain DNS.
    #[must_use]
    pub fn new(servers: impl IntoIterator<Item = IpAddr>) -> Self {
        Self {
            servers: servers.into_iter().map(IpAddress::from).collect(),
            search_domains: Vec::new(),
            match_domains: Vec::new(),
            match_domains_no_search: false,
            transport: DnsTransport::Plain,
        }
    }

    #[must_use]
    pub fn search_domains(mut self, domains: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.search_domains = domains.into_iter().map(Into::into).collect();
        self
    }

    #[must_use]
    pub fn match_domains(mut self, domains: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.match_domains = domains.into_iter().map(Into::into).collect();
        self
    }

    /// Keep the match domains out of the search list (iOS).
    #[must_use]
    pub const fn match_domains_no_search(mut self, no_search: bool) -> Self {
        self.match_domains_no_search = no_search;
        self
    }

    /// Encrypted DNS (iOS 14+). Android has no app-set encrypted DNS for
    /// a VPN: [`Tunnel::establish`](crate::Tunnel::establish) fails with
    /// [`TunnelError::Unsupported`] there.
    #[must_use]
    pub fn transport(mut self, transport: DnsTransport) -> Self {
        self.transport = transport;
        self
    }
}

/// How the system talks to the tunnel's resolvers.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum DnsTransport {
    /// Port 53, UDP / TCP.
    #[default]
    Plain,
    /// DNS over HTTPS to this URL (iOS `NEDNSOverHTTPSSettings.serverURL`).
    Https(String),
    /// DNS over TLS, checking this server name (iOS
    /// `NEDNSOverTLSSettings.serverName`).
    Tls(String),
}

/// Which apps the tunnel carries (Android per-app VPN).
///
/// Android `addAllowedApplication` / `addDisallowedApplication`. iOS has
/// no app-set equivalent (per-app VPN there is an MDM `NEAppRule`), so
/// any filter but [`AppFilter::All`] is [`TunnelError::Unsupported`] there.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum AppFilter {
    /// Every app.
    #[default]
    All,
    /// Only these package names; every other app bypasses the tunnel.
    Only(Vec<String>),
    /// Every app except these package names.
    Except(Vec<String>),
}

/// An IP address family.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IpFamily {
    V4,
    V6,
}

/// Settings of the tunnel interface. Built and validated by
/// [`TunnelConfig::builder`]; fields are read-only.
///
/// What each platform does with a setting it cannot apply: settings that
/// change who or what the tunnel carries fail
/// [`Tunnel::establish`](crate::Tunnel::establish) with
/// [`TunnelError::Unsupported`]; labels and hints are ignored.
///
/// | Setting | Android | iOS |
/// |---|---|---|
/// | addresses, routes, MTU, DNS servers, search domains | yes | yes |
/// | [`exclude`](TunnelConfigBuilder::exclude) | 13+ (`excludeRoute`), else unsupported | yes |
/// | DNS `match_domains` | ignored (every query uses the servers) | yes |
/// | DNS `match_domains_no_search` | ignored | yes |
/// | [`DnsTransport`] other than plain | unsupported | 14+ |
/// | [`apps`](TunnelConfigBuilder::apps) | yes | unsupported |
/// | [`allow_bypass`](TunnelConfigBuilder::allow_bypass) | yes | unsupported |
/// | [`allow_family`](TunnelConfigBuilder::allow_family) | yes | ignored (iOS never blocks a family the tunnel does not configure) |
/// | [`blocking`](TunnelConfigBuilder::blocking) | yes | unsupported |
/// | [`metered`](TunnelConfigBuilder::metered) | 10+, else unsupported | unsupported |
/// | [`proxy`](TunnelConfigBuilder::proxy) | 10+, see [`ProxyConfig`] | yes |
/// | [`remote_address`](TunnelConfigBuilder::remote_address) | ignored | `tunnelRemoteAddress` |
/// | [`tunnel_overhead`](TunnelConfigBuilder::tunnel_overhead) | unsupported | `tunnelOverheadBytes` |
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TunnelConfig {
    session: String,
    addresses: Vec<IpNet>,
    routes: Vec<IpNet>,
    excluded_routes: Vec<IpNet>,
    dns: Option<DnsConfig>,
    mtu: u16,
    apps: AppFilter,
    allow_bypass: bool,
    allowed_families: Vec<IpFamily>,
    blocking: bool,
    metered: Option<bool>,
    proxy: Option<ProxyConfig>,
    remote_address: Option<String>,
    tunnel_overhead: Option<u16>,
}

impl TunnelConfig {
    /// Start a configuration for the session named `session` (Android
    /// `setSession`, shown in the system VPN dialog).
    pub fn builder(session: impl Into<String>) -> TunnelConfigBuilder {
        TunnelConfigBuilder {
            config: Self {
                session: session.into(),
                addresses: Vec::new(),
                routes: Vec::new(),
                excluded_routes: Vec::new(),
                dns: None,
                mtu: DEFAULT_MTU,
                apps: AppFilter::All,
                allow_bypass: false,
                allowed_families: Vec::new(),
                blocking: false,
                metered: None,
                proxy: None,
                remote_address: None,
                tunnel_overhead: None,
            },
        }
    }

    #[must_use]
    pub fn session(&self) -> &str {
        &self.session
    }

    /// Interface addresses.
    #[must_use]
    pub fn addresses(&self) -> &[IpNet] {
        &self.addresses
    }

    /// Destinations sent into the tunnel.
    #[must_use]
    pub fn routes(&self) -> &[IpNet] {
        &self.routes
    }

    /// Destinations kept out of the tunnel even when a route covers them.
    #[must_use]
    pub fn excluded_routes(&self) -> &[IpNet] {
        &self.excluded_routes
    }

    #[must_use]
    pub const fn dns(&self) -> Option<&DnsConfig> {
        self.dns.as_ref()
    }

    #[must_use]
    pub const fn mtu(&self) -> u16 {
        self.mtu
    }

    /// Which apps the tunnel carries (Android).
    #[must_use]
    pub const fn apps(&self) -> &AppFilter {
        &self.apps
    }

    /// Apps may bind sockets to other networks (Android `allowBypass`).
    #[must_use]
    pub const fn allows_bypass(&self) -> bool {
        self.allow_bypass
    }

    /// Families let through without an address or route (Android
    /// `allowFamily`).
    #[must_use]
    pub fn allowed_families(&self) -> &[IpFamily] {
        &self.allowed_families
    }

    /// The descriptor blocks (Android `setBlocking`).
    #[must_use]
    pub const fn is_blocking(&self) -> bool {
        self.blocking
    }

    /// `Some` overrides whether the VPN network is metered (Android 10+
    /// `setMetered`); `None` keeps the platform default.
    #[must_use]
    pub const fn metered(&self) -> Option<bool> {
        self.metered
    }

    #[must_use]
    pub const fn proxy(&self) -> Option<&ProxyConfig> {
        self.proxy.as_ref()
    }

    /// Label of the tunnel's far end (iOS `tunnelRemoteAddress`).
    #[must_use]
    pub fn remote_address(&self) -> Option<&str> {
        self.remote_address.as_deref()
    }

    /// Bytes the tunnel adds to each packet (iOS `tunnelOverheadBytes`).
    #[must_use]
    pub const fn tunnel_overhead(&self) -> Option<u16> {
        self.tunnel_overhead
    }

    /// Check what [`TunnelConfigBuilder::build`] checks, for a config that
    /// came off the wire.
    ///
    /// # Errors
    /// The first [`ConfigError`] found.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.session.trim().is_empty() {
            return Err(ConfigError::EmptySession);
        }
        if self.addresses.is_empty() {
            return Err(ConfigError::NoAddress);
        }
        let nets = self
            .addresses
            .iter()
            .chain(&self.routes)
            .chain(&self.excluded_routes);
        for net in nets {
            let Some(ip) = net.ip() else {
                return Err(ConfigError::InvalidNet(net.to_string()));
            };
            // Re-checks the prefix of a config decoded from the wire.
            IpNet::new(ip, net.prefix)?;
        }
        if let Some(dns) = &self.dns {
            if dns.servers.is_empty() {
                return Err(ConfigError::NoDnsServer);
            }
            if let Some(bad) = dns.servers.iter().find(|s| s.ip().is_none()) {
                return Err(ConfigError::InvalidNet(format!("{:?}", bad.octets)));
            }
            if let DnsTransport::Https(text) | DnsTransport::Tls(text) = &dns.transport
                && text.trim().is_empty()
            {
                return Err(ConfigError::InvalidDnsTransport);
            }
        }
        if let AppFilter::Only(apps) | AppFilter::Except(apps) = &self.apps
            && (apps.is_empty() || apps.iter().any(|app| app.trim().is_empty()))
        {
            return Err(ConfigError::InvalidAppFilter);
        }
        if let Some(proxy) = &self.proxy {
            proxy.validate()?;
        }
        let carries_v6 = self.addresses.iter().any(IpNet::is_v6_len);
        let min = if carries_v6 { MIN_MTU_V6 } else { MIN_MTU_V4 };
        if self.mtu < min {
            return Err(ConfigError::MtuTooSmall { mtu: self.mtu, min });
        }
        Ok(())
    }
}

/// Builder of a validated [`TunnelConfig`].
///
/// ```
/// use istmo_vpn::{DnsConfig, IpNet, TunnelConfig};
///
/// let config = TunnelConfig::builder("acequia")
///     .address("100.64.0.7/32".parse()?)
///     .address("fd7a:115c:a1e0::7/128".parse()?)
///     .route("100.64.0.0/10".parse()?)
///     .route(IpNet::default_v4()) // exit node
///     .exclude("192.168.1.0/24".parse()?)
///     .dns(DnsConfig::new(["100.100.100.100".parse()?]).match_domains(["corp.example"]))
///     .mtu(1280)
///     .build()?;
/// assert_eq!(config.routes().len(), 2);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone)]
#[must_use]
pub struct TunnelConfigBuilder {
    config: TunnelConfig,
}

impl TunnelConfigBuilder {
    /// Add an interface address.
    pub fn address(mut self, net: IpNet) -> Self {
        self.config.addresses.push(net);
        self
    }

    /// Send `net` into the tunnel. [`IpNet::default_v4`] /
    /// [`IpNet::default_v6`] make it a full tunnel.
    pub fn route(mut self, net: IpNet) -> Self {
        self.config.routes.push(net);
        self
    }

    /// Keep `net` out of the tunnel (the coordinator, the local LAN).
    /// Honoured on iOS and Android 13+; older Android fails
    /// [`Tunnel::establish`](crate::Tunnel::establish) with
    /// [`TunnelError::Unsupported`].
    pub fn exclude(mut self, net: IpNet) -> Self {
        self.config.excluded_routes.push(net);
        self
    }

    pub fn dns(mut self, dns: DnsConfig) -> Self {
        self.config.dns = Some(dns);
        self
    }

    /// Interface MTU; 1280 unless set.
    pub const fn mtu(mut self, mtu: u16) -> Self {
        self.config.mtu = mtu;
        self
    }

    /// Carry only some apps, or all but some (Android; unsupported on
    /// iOS). Package names must be installed, or `establish` fails with
    /// [`TunnelError::InvalidConfig`].
    pub fn apps(mut self, apps: AppFilter) -> Self {
        self.config.apps = apps;
        self
    }

    /// Let apps send around the tunnel, e.g. with
    /// `ConnectivityManager.bindProcessToNetwork` (Android `allowBypass`;
    /// unsupported on iOS).
    pub const fn allow_bypass(mut self, allow: bool) -> Self {
        self.config.allow_bypass = allow;
        self
    }

    /// Let `family` through to the physical network although the tunnel
    /// has no address, route or resolver of that family (Android
    /// `allowFamily`; Android otherwise blocks it). iOS never blocks it,
    /// so this changes nothing there.
    pub fn allow_family(mut self, family: IpFamily) -> Self {
        if !self.config.allowed_families.contains(&family) {
            self.config.allowed_families.push(family);
        }
        self
    }

    /// Blocking descriptor (Android `setBlocking`; non-blocking unless
    /// set). Unsupported on iOS, where the descriptor is the provider's.
    pub const fn blocking(mut self, blocking: bool) -> Self {
        self.config.blocking = blocking;
        self
    }

    /// Mark the VPN network metered, or inherit the underlying network's
    /// state with `false` (Android 10+ `setMetered`; apps targeting
    /// Android 10 are metered by default). Unsupported on iOS.
    pub const fn metered(mut self, metered: bool) -> Self {
        self.config.metered = Some(metered);
        self
    }

    /// HTTP proxy recommended to apps; see [`ProxyConfig`] for what each
    /// platform honours.
    pub fn proxy(mut self, proxy: ProxyConfig) -> Self {
        self.config.proxy = Some(proxy);
        self
    }

    /// The far end shown for the tunnel (iOS `tunnelRemoteAddress`,
    /// `127.0.0.1` unless set: a mesh has no single remote). Ignored on
    /// Android.
    pub fn remote_address(mut self, address: impl Into<String>) -> Self {
        self.config.remote_address = Some(address.into());
        self
    }

    /// Let iOS derive the MTU from the physical interface minus `bytes`
    /// of tunnel headers (`tunnelOverheadBytes`) instead of the fixed
    /// [`Self::mtu`]. Unsupported on Android.
    pub const fn tunnel_overhead(mut self, bytes: u16) -> Self {
        self.config.tunnel_overhead = Some(bytes);
        self
    }

    /// # Errors
    /// [`ConfigError`] when the session name is blank, no address is set,
    /// the DNS config lists no server or the MTU is below 576 (IPv4) /
    /// 1280 (with an IPv6 address).
    pub fn build(self) -> Result<TunnelConfig, ConfigError> {
        self.config.validate()?;
        Ok(self.config)
    }
}

/// Why a [`TunnelConfig`] is rejected. Local to Rust; never on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfigError {
    EmptySession,
    NoAddress,
    NoDnsServer,
    PrefixTooLong {
        address: IpAddr,
        prefix: u8,
    },
    /// Text that is not `address[/prefix]`, or octets of a foreign
    /// payload that are not an address.
    InvalidNet(String),
    MtuTooSmall {
        mtu: u16,
        min: u16,
    },
    /// An [`AppFilter`] with no package name, or a blank one.
    InvalidAppFilter,
    /// A DNS-over-HTTPS URL or DNS-over-TLS server name is blank.
    InvalidDnsTransport,
    /// A proxy without a server, with a blank host or port 0, or a blank
    /// PAC source.
    InvalidProxy(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptySession => f.write_str("tunnel session name is empty"),
            Self::NoAddress => f.write_str("tunnel has no interface address"),
            Self::NoDnsServer => f.write_str("DNS config lists no server"),
            Self::PrefixTooLong { address, prefix } => {
                write!(f, "prefix /{prefix} is too long for {address}")
            }
            Self::InvalidNet(text) => write!(f, "not an address or network: {text}"),
            Self::MtuTooSmall { mtu, min } => write!(f, "MTU {mtu} is below the minimum {min}"),
            Self::InvalidAppFilter => {
                f.write_str("app filter lists no app or a blank package name")
            }
            Self::InvalidDnsTransport => {
                f.write_str("encrypted DNS needs a server URL or server name")
            }
            Self::InvalidProxy(detail) => write!(f, "invalid proxy: {detail}"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// What [`Tunnel::establish`](crate::Tunnel::establish) produced.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Established {
    /// Android: the tunnel descriptor, detached; the receiver owns it.
    /// iOS: `None` (the provider keeps its `utun`).
    pub fd: Option<i32>,
}

/// Kind of the physical network under the tunnel.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnderlayKind {
    Wifi,
    Cellular,
    Ethernet,
    Other,
}

/// The physical network under the tunnel.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UnderlayPath {
    /// A network is usable; `false` means offline (keep the tunnel and
    /// wait).
    pub available: bool,
    pub kind: UnderlayKind,
    /// Metered (Android) / expensive (iOS).
    pub expensive: bool,
    /// Interface name (`wlan0`, `en0`), when the platform reports one.
    /// [`Tunnel::bind_to_underlay`](crate::Tunnel::bind_to_underlay) binds
    /// to this network.
    pub interface: Option<String>,
    /// The underlying (non-VPN) network's resolvers, which a stub resolver
    /// inside the tunnel forwards names to. Android fills it from
    /// `ConnectivityManager.getLinkProperties(network).dnsServers` of the
    /// network reported here. iOS sends it empty: `NWPath` exposes no
    /// resolvers, so apps there route only their own domains to the tunnel
    /// with split DNS (`DnsConfig::match_domains`) and leave the rest to
    /// the system.
    pub dns_servers: Vec<IpAddress>,
}

/// Failures of the [`Tunnel`](crate::Tunnel) contract and of
/// [`TunnelHandler::start`](crate::TunnelHandler::start).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TunnelError {
    /// No tunnel session in this process: the Android service is not
    /// running, or the call is not made inside the iOS provider.
    NotRunning,
    /// Android: `establish()` returned no interface because consent was
    /// withdrawn or never given.
    ConsentRequired,
    /// The platform rejected the configuration.
    InvalidConfig(String),
    /// The platform has no such feature (excluded routes before Android
    /// 13).
    Unsupported(String),
    /// Android `protect` refused the socket.
    ProtectFailed,
    /// The handler or the platform failed.
    Failed(String),
}

impl fmt::Display for TunnelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRunning => f.write_str("no tunnel is running in this process"),
            Self::ConsentRequired => f.write_str("VPN consent was withdrawn or never given"),
            Self::InvalidConfig(detail) => write!(f, "tunnel configuration rejected: {detail}"),
            Self::Unsupported(what) => write!(f, "unsupported on this platform: {what}"),
            Self::ProtectFailed => f.write_str("the socket could not be protected from the tunnel"),
            Self::Failed(detail) => write!(f, "tunnel failed: {detail}"),
        }
    }
}

impl std::error::Error for TunnelError {}

impl TunnelError {
    /// Recover the typed domain error from a failed client call.
    ///
    /// # Errors
    /// Hands back `err` unchanged when it is a transport failure or
    /// carries bytes that do not decode as a [`TunnelError`].
    pub fn try_from_istmo(err: IstmoError) -> Result<Self, IstmoError> {
        match err {
            IstmoError::PluginError { bytes } => match istmo_core::codec::decode::<Self>(&bytes) {
                Ok((domain, _)) => Ok(domain),
                Err(_) => Err(IstmoError::PluginError { bytes }),
            },
            other => Err(other),
        }
    }
}

/// Lossy: transport failures flatten into [`TunnelError::Failed`].
impl From<IstmoError> for TunnelError {
    fn from(err: IstmoError) -> Self {
        Self::try_from_istmo(err).unwrap_or_else(|err| Self::Failed(err.to_string()))
    }
}

impl From<ConfigError> for TunnelError {
    fn from(err: ConfigError) -> Self {
        Self::InvalidConfig(err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(s: &str) -> IpNet {
        s.parse().unwrap()
    }

    #[test]
    fn parses_networks_and_host_routes() {
        assert_eq!(net("10.0.0.0/8").to_string(), "10.0.0.0/8");
        assert_eq!(net("100.64.0.7").prefix(), 32);
        assert_eq!(net("fd7a::7").prefix(), 128);
        assert_eq!(IpNet::default_v6().to_string(), "::/0");
        assert!(matches!(
            "10.0.0.0/33".parse::<IpNet>(),
            Err(ConfigError::PrefixTooLong { prefix: 33, .. })
        ));
        assert!(matches!(
            "nope/8".parse::<IpNet>(),
            Err(ConfigError::InvalidNet(_))
        ));
    }

    #[test]
    fn builder_rejects_incomplete_configs() {
        assert_eq!(
            TunnelConfig::builder(" ").address(net("10.0.0.1")).build(),
            Err(ConfigError::EmptySession)
        );
        assert_eq!(
            TunnelConfig::builder("s").build(),
            Err(ConfigError::NoAddress)
        );
        assert_eq!(
            TunnelConfig::builder("s")
                .address(net("10.0.0.1"))
                .dns(DnsConfig::new([]))
                .build(),
            Err(ConfigError::NoDnsServer)
        );
    }

    #[test]
    fn mtu_floor_depends_on_ipv6() {
        let v4 = TunnelConfig::builder("s").address(net("10.0.0.1")).mtu(600);
        assert!(v4.build().is_ok());
        let v6 = TunnelConfig::builder("s")
            .address(net("10.0.0.1"))
            .address(net("fd00::1"))
            .mtu(600);
        assert_eq!(
            v6.build(),
            Err(ConfigError::MtuTooSmall {
                mtu: 600,
                min: 1280
            })
        );
    }

    #[test]
    fn validate_catches_foreign_payloads() {
        let mut config = TunnelConfig::builder("s")
            .address(net("10.0.0.1"))
            .build()
            .unwrap();
        config.routes.push(IpNet {
            address: IpAddress { octets: vec![1, 2] },
            prefix: 0,
        });
        assert!(matches!(config.validate(), Err(ConfigError::InvalidNet(_))));
        config.routes[0] = IpNet {
            address: Ipv4Addr::LOCALHOST.into(),
            prefix: 40,
        };
        assert!(matches!(
            config.validate(),
            Err(ConfigError::PrefixTooLong { prefix: 40, .. })
        ));
    }

    #[test]
    fn tunnel_error_survives_the_wire() {
        let bytes = istmo_core::codec::encode(&TunnelError::ProtectFailed).unwrap();
        let err = IstmoError::PluginError { bytes };
        assert_eq!(TunnelError::from(err), TunnelError::ProtectFailed);
    }
}
