//! The DNS configuration, validated before it crosses to the native side,
//! and the contract's status, capability and error types.

use std::fmt;
use std::net::IpAddr;

use istmo_core::IstmoError;
use istmo_macros::message;

/// How the system reaches the resolver.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DnsTransport {
    /// DNS over HTTPS (`NEDNSOverHTTPSSettings.serverURL`), e.g.
    /// `https://dns.example.com/dns-query`.
    Https(String),
    /// DNS over TLS (`NEDNSOverTLSSettings.serverName`), the name the
    /// resolver's certificate carries.
    Tls(String),
}

/// One `NEOnDemandRule` condition.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InterfaceMatch {
    Any,
    Wifi,
    Cellular,
}

/// What an [`OnDemandRule`] does when it matches: `Connect` applies the
/// DNS settings, `Disconnect` leaves the network's own resolver.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OnDemandAction {
    Connect,
    Disconnect,
    Ignore,
}

/// One `NEOnDemandRule`; the first matching rule wins.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OnDemandRule {
    pub action: OnDemandAction,
    pub interface: InterfaceMatch,
    /// Wi-Fi network names; empty matches any.
    pub ssids: Vec<String>,
    /// Search domains of the current network; empty matches any.
    pub dns_domains: Vec<String>,
}

impl OnDemandRule {
    #[must_use]
    pub const fn new(action: OnDemandAction, interface: InterfaceMatch) -> Self {
        Self {
            action,
            interface,
            ssids: Vec::new(),
            dns_domains: Vec::new(),
        }
    }
}

/// The app's system DNS configuration (`NEDNSSettingsManager.shared()`).
/// Built with [`DnsSettingsConfig::builder`].
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DnsSettingsConfig {
    name: String,
    transport: DnsTransport,
    servers: Vec<String>,
    client_identity: Option<Vec<u8>>,
    match_domains: Vec<String>,
    match_domains_no_search: bool,
    search_domains: Vec<String>,
    domain_name: Option<String>,
    on_demand_rules: Vec<OnDemandRule>,
    allow_failover: bool,
}

impl DnsSettingsConfig {
    /// A configuration named `name` (shown in Settings) using `transport`.
    pub fn builder(name: impl Into<String>, transport: DnsTransport) -> DnsSettingsConfigBuilder {
        DnsSettingsConfigBuilder(Self {
            name: name.into(),
            transport,
            servers: Vec::new(),
            client_identity: None,
            match_domains: Vec::new(),
            match_domains_no_search: false,
            search_domains: Vec::new(),
            domain_name: None,
            on_demand_rules: Vec::new(),
            allow_failover: false,
        })
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub const fn transport(&self) -> &DnsTransport {
        &self.transport
    }

    #[must_use]
    pub fn servers(&self) -> &[String] {
        &self.servers
    }
}

/// Builder of [`DnsSettingsConfig`]; [`build`](Self::build) validates.
#[derive(Debug, Clone)]
#[must_use]
pub struct DnsSettingsConfigBuilder(DnsSettingsConfig);

impl DnsSettingsConfigBuilder {
    /// An address of the resolver (`servers`), so the system can reach it
    /// without resolving its name first.
    pub fn server(mut self, address: IpAddr) -> Self {
        self.0.servers.push(address.to_string());
        self
    }

    /// iOS 16+: authenticate to the resolver with the client identity
    /// behind this persistent keychain reference (`identityReference`).
    pub fn client_identity(mut self, keychain_ref: impl Into<Vec<u8>>) -> Self {
        self.0.client_identity = Some(keychain_ref.into());
        self
    }

    /// Only names under these domains use the resolver (`matchDomains`);
    /// every name when none is given.
    pub fn match_domain(mut self, domain: impl Into<String>) -> Self {
        self.0.match_domains.push(domain.into());
        self
    }

    /// Keep the match domains out of the search list
    /// (`matchDomainsNoSearch`).
    pub const fn match_domains_no_search(mut self, no_search: bool) -> Self {
        self.0.match_domains_no_search = no_search;
        self
    }

    /// Append to the search list (`searchDomains`).
    pub fn search_domain(mut self, domain: impl Into<String>) -> Self {
        self.0.search_domains.push(domain.into());
        self
    }

    /// The primary domain (`domainName`).
    pub fn domain_name(mut self, domain: impl Into<String>) -> Self {
        self.0.domain_name = Some(domain.into());
        self
    }

    /// When the settings apply (`onDemandRules`); always when empty.
    pub fn on_demand_rule(mut self, rule: OnDemandRule) -> Self {
        self.0.on_demand_rules.push(rule);
        self
    }

    /// iOS 26+: fall back to the network's resolver when this one fails
    /// (`allowFailover`).
    pub const fn allow_failover(mut self, allow: bool) -> Self {
        self.0.allow_failover = allow;
        self
    }

    /// # Errors
    /// [`ConfigError`] naming the first invalid field.
    pub fn build(self) -> Result<DnsSettingsConfig, ConfigError> {
        let config = self.0;
        if config.name.trim().is_empty() {
            return Err(ConfigError::EmptyName);
        }
        match &config.transport {
            DnsTransport::Https(url)
                if !url.starts_with("https://") || url.len() <= "https://".len() =>
            {
                return Err(ConfigError::NotHttps(url.clone()));
            }
            DnsTransport::Tls(name) if !is_domain(name) => {
                return Err(ConfigError::InvalidDomain(name.clone()));
            }
            DnsTransport::Https(_) | DnsTransport::Tls(_) => {}
        }
        if config.client_identity.as_ref().is_some_and(Vec::is_empty) {
            return Err(ConfigError::EmptyIdentity);
        }
        let domains = config
            .match_domains
            .iter()
            .chain(&config.search_domains)
            .chain(&config.domain_name);
        if let Some(bad) = domains.into_iter().find(|domain| !is_domain(domain)) {
            return Err(ConfigError::InvalidDomain(bad.clone()));
        }
        Ok(config)
    }
}

/// Non-empty, no whitespace. `""` as a match domain is not accepted: no
/// match domains already means every name.
fn is_domain(name: &str) -> bool {
    !name.trim().is_empty() && !name.contains(char::is_whitespace)
}

/// An invalid configuration field, caught before anything reaches the OS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    EmptyName,
    /// The DNS-over-HTTPS URL must be `https://`.
    NotHttps(String),
    InvalidDomain(String),
    EmptyIdentity,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyName => f.write_str("the configuration name is empty"),
            Self::NotHttps(url) => write!(f, "`{url}` is not an https:// URL"),
            Self::InvalidDomain(domain) => write!(f, "`{domain}` is not a domain name"),
            Self::EmptyIdentity => f.write_str("the client identity reference is empty"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// The installed configuration as the system sees it.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DnsSettingsStatus {
    pub installed: bool,
    /// `isEnabled`, read only: the person turns the configuration on in
    /// the Settings app. Apps cannot.
    pub enabled: bool,
}

/// What this OS version supports.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DnsSettingsCapabilities {
    /// `NEDNSSettingsManager`: iOS 14+.
    pub encrypted_dns: bool,
    /// [`DnsSettingsConfigBuilder::client_identity`]: iOS 16+.
    pub client_identity: bool,
    /// [`DnsSettingsConfigBuilder::allow_failover`]: iOS 26+.
    pub failover: bool,
}

/// Failures of the [`DnsSettings`](crate::DnsSettings) contract.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DnsSettingsError {
    /// `NEDNSSettingsManagerError.configurationInvalid`, or an unparsable URL.
    InvalidConfig(String),
    /// `configurationDisabled`.
    Disabled,
    /// `configurationStale`: changed elsewhere; apply again.
    Stale,
    /// `configurationCannotBeRemoved` (installed by a profile).
    CannotBeRemoved,
    /// Not on this OS or version; the text names what is missing.
    Unsupported(String),
    Platform(String),
}

impl fmt::Display for DnsSettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(detail) => write!(f, "invalid DNS configuration: {detail}"),
            Self::Disabled => f.write_str("the DNS configuration is disabled"),
            Self::Stale => f.write_str("the DNS configuration changed elsewhere"),
            Self::CannotBeRemoved => f.write_str("the DNS configuration cannot be removed"),
            Self::Unsupported(what) => write!(f, "unsupported: {what}"),
            Self::Platform(detail) => write!(f, "DNS settings error: {detail}"),
        }
    }
}

impl std::error::Error for DnsSettingsError {}

impl DnsSettingsError {
    /// Recover the typed domain error from a failed client call.
    ///
    /// # Errors
    /// Hands back `err` unchanged when it is a transport failure or
    /// carries bytes that do not decode as a [`DnsSettingsError`].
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

/// Lossy: transport failures flatten into [`DnsSettingsError::Platform`].
impl From<IstmoError> for DnsSettingsError {
    fn from(err: IstmoError) -> Self {
        Self::try_from_istmo(err).unwrap_or_else(|err| Self::Platform(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_doh_and_dot() {
        let doh = DnsSettingsConfig::builder(
            "Example DNS",
            DnsTransport::Https("https://dns.example.com/dns-query".into()),
        )
        .server("192.0.2.1".parse().unwrap())
        .server("2001:db8::1".parse().unwrap())
        .match_domain("example.com")
        .build()
        .unwrap();
        assert_eq!(doh.servers(), ["192.0.2.1", "2001:db8::1"]);
        assert!(
            DnsSettingsConfig::builder("dot", DnsTransport::Tls("dns.example.com".into()))
                .build()
                .is_ok()
        );
    }

    #[test]
    fn rejects_invalid_fields() {
        let doh = || DnsTransport::Https("https://dns.example/".into());
        let err = |b: DnsSettingsConfigBuilder| b.build().unwrap_err();
        assert_eq!(
            err(DnsSettingsConfig::builder("", doh())),
            ConfigError::EmptyName
        );
        assert_eq!(
            err(DnsSettingsConfig::builder(
                "n",
                DnsTransport::Https("http://x".into())
            )),
            ConfigError::NotHttps("http://x".into())
        );
        assert_eq!(
            err(DnsSettingsConfig::builder(
                "n",
                DnsTransport::Tls(" ".into())
            )),
            ConfigError::InvalidDomain(" ".into())
        );
        assert_eq!(
            err(DnsSettingsConfig::builder("n", doh()).search_domain("a b")),
            ConfigError::InvalidDomain("a b".into())
        );
        assert_eq!(
            err(DnsSettingsConfig::builder("n", doh()).client_identity(Vec::new())),
            ConfigError::EmptyIdentity
        );
    }
}
