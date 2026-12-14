//! The relay configuration, validated before it crosses to the native
//! side, and the contract's status, capability and error types.

use std::fmt;

use istmo_core::IstmoError;
use istmo_macros::message;

/// One HTTP header the relay requests carry (`additionalHTTPHeaderFields`).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HttpHeader {
    pub name: String,
    pub value: String,
}

/// A client certificate for the relay: PKCS#12 archive and passphrase
/// (`identityData` / `identityDataPassword`).
#[message(crate = "::istmo_core")]
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct RelayIdentity {
    pub pkcs12: Vec<u8>,
    pub password: String,
}

/// Never prints key material.
impl fmt::Debug for RelayIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RelayIdentity(..)")
    }
}

/// One relay server (`NERelay`): an HTTPS proxy that carries TCP with
/// `CONNECT` and UDP with `connect-udp` (MASQUE, RFC 9298).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RelayServer {
    http3_url: Option<String>,
    http2_url: Option<String>,
    doh_url: Option<String>,
    headers: Vec<HttpHeader>,
    raw_public_keys: Vec<Vec<u8>>,
    identity: Option<RelayIdentity>,
    synthetic_ipv4_prefix: Option<String>,
    synthetic_ipv6_prefix: Option<String>,
}

impl RelayServer {
    /// A relay reached over HTTP/3 (`http3RelayURL`), e.g.
    /// `https://relay.example.com/.well-known/masque/udp/{target_host}/{target_port}/`.
    #[must_use]
    pub fn http3(url: impl Into<String>) -> Self {
        Self::empty().with_http3(url)
    }

    /// A relay reached over HTTP/2 (`http2RelayURL`).
    #[must_use]
    pub fn http2(url: impl Into<String>) -> Self {
        Self::empty().with_http2(url)
    }

    const fn empty() -> Self {
        Self {
            http3_url: None,
            http2_url: None,
            doh_url: None,
            headers: Vec::new(),
            raw_public_keys: Vec::new(),
            identity: None,
            synthetic_ipv4_prefix: None,
            synthetic_ipv6_prefix: None,
        }
    }

    /// Also reachable over HTTP/3; with both set the system prefers it.
    #[must_use]
    pub fn with_http3(mut self, url: impl Into<String>) -> Self {
        self.http3_url = Some(url.into());
        self
    }

    /// Also reachable over HTTP/2 (fallback when QUIC is blocked).
    #[must_use]
    pub fn with_http2(mut self, url: impl Into<String>) -> Self {
        self.http2_url = Some(url.into());
        self
    }

    /// DNS-over-HTTPS resolver used through the relay (`dnsOverHTTPSURL`).
    #[must_use]
    pub fn doh(mut self, url: impl Into<String>) -> Self {
        self.doh_url = Some(url.into());
        self
    }

    /// Extra header on every request to the relay (an access token).
    #[must_use]
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push(HttpHeader {
            name: name.into(),
            value: value.into(),
        });
        self
    }

    /// Pin the relay's TLS raw public key (`rawPublicKeys`, RFC 7250).
    #[must_use]
    pub fn raw_public_key(mut self, key: impl Into<Vec<u8>>) -> Self {
        self.raw_public_keys.push(key.into());
        self
    }

    /// Authenticate to the relay with a client certificate.
    #[must_use]
    pub fn identity(mut self, identity: RelayIdentity) -> Self {
        self.identity = Some(identity);
        self
    }

    /// NAT64-style prefixes the system synthesizes DNS answers from, for
    /// names the relay resolves (`syntheticDNSAnswerIPv4Prefix` /
    /// `…IPv6Prefix`), e.g. `"198.18.0.0/15"` and `"2001:db8::/96"`.
    #[must_use]
    pub fn synthetic_dns_prefixes(
        mut self,
        ipv4: Option<impl Into<String>>,
        ipv6: Option<impl Into<String>>,
    ) -> Self {
        self.synthetic_ipv4_prefix = ipv4.map(Into::into);
        self.synthetic_ipv6_prefix = ipv6.map(Into::into);
        self
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if self.http3_url.is_none() && self.http2_url.is_none() {
            return Err(ConfigError::NoRelayUrl);
        }
        for url in [&self.http3_url, &self.http2_url, &self.doh_url]
            .into_iter()
            .flatten()
        {
            if !url.starts_with("https://") || url.len() <= "https://".len() {
                return Err(ConfigError::NotHttps(url.clone()));
            }
        }
        if self.headers.iter().any(|h| h.name.trim().is_empty()) {
            return Err(ConfigError::EmptyHeaderName);
        }
        if self.identity.as_ref().is_some_and(|i| i.pkcs12.is_empty()) {
            return Err(ConfigError::EmptyIdentity);
        }
        Ok(())
    }
}

/// When an [`OnDemandRule`] applies.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InterfaceMatch {
    Any,
    Wifi,
    Cellular,
}

/// What an [`OnDemandRule`] does when it matches.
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

/// The app's system relay configuration (`NERelayManager.shared()`).
/// Built with [`RelayConfig::builder`].
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RelayConfig {
    name: String,
    relays: Vec<RelayServer>,
    match_domains: Vec<String>,
    excluded_domains: Vec<String>,
    match_fqdns: Vec<String>,
    excluded_fqdns: Vec<String>,
    on_demand_rules: Vec<OnDemandRule>,
    ui_toggle: bool,
}

impl RelayConfig {
    /// A configuration named `name` (shown in Settings) through `relay`.
    pub fn builder(name: impl Into<String>, relay: RelayServer) -> RelayConfigBuilder {
        RelayConfigBuilder(Self {
            name: name.into(),
            relays: vec![relay],
            match_domains: Vec::new(),
            excluded_domains: Vec::new(),
            match_fqdns: Vec::new(),
            excluded_fqdns: Vec::new(),
            on_demand_rules: Vec::new(),
            ui_toggle: true,
        })
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn relays(&self) -> &[RelayServer] {
        &self.relays
    }
}

/// Builder of [`RelayConfig`]; [`build`](Self::build) validates.
#[derive(Debug, Clone)]
#[must_use]
pub struct RelayConfigBuilder(RelayConfig);

impl RelayConfigBuilder {
    /// Another relay, after the previous ones in `relays`.
    pub fn relay(mut self, relay: RelayServer) -> Self {
        self.0.relays.push(relay);
        self
    }

    /// Only these domains and their subdomains use the relay
    /// (`matchDomains`); every domain when none is given.
    pub fn match_domain(mut self, domain: impl Into<String>) -> Self {
        self.0.match_domains.push(domain.into());
        self
    }

    /// Never relay these domains (`excludedDomains`).
    pub fn exclude_domain(mut self, domain: impl Into<String>) -> Self {
        self.0.excluded_domains.push(domain.into());
        self
    }

    /// Exact host names to relay (`matchFQDNs`).
    pub fn match_fqdn(mut self, fqdn: impl Into<String>) -> Self {
        self.0.match_fqdns.push(fqdn.into());
        self
    }

    /// Exact host names never relayed (`excludedFQDNs`).
    pub fn exclude_fqdn(mut self, fqdn: impl Into<String>) -> Self {
        self.0.excluded_fqdns.push(fqdn.into());
        self
    }

    /// When the relay applies (`onDemandRules`); always when empty.
    pub fn on_demand_rule(mut self, rule: OnDemandRule) -> Self {
        self.0.on_demand_rules.push(rule);
        self
    }

    /// Whether the person may turn the relay on and off in Settings
    /// (`isUIToggleEnabled`, default `true`).
    pub const fn ui_toggle(mut self, enabled: bool) -> Self {
        self.0.ui_toggle = enabled;
        self
    }

    /// # Errors
    /// [`ConfigError`] naming the first invalid field.
    pub fn build(self) -> Result<RelayConfig, ConfigError> {
        let config = self.0;
        if config.name.trim().is_empty() {
            return Err(ConfigError::EmptyName);
        }
        for relay in &config.relays {
            relay.validate()?;
        }
        let domains = config
            .match_domains
            .iter()
            .chain(&config.excluded_domains)
            .chain(&config.match_fqdns)
            .chain(&config.excluded_fqdns);
        for domain in domains {
            if domain.trim().is_empty() || domain.contains(char::is_whitespace) {
                return Err(ConfigError::InvalidDomain(domain.clone()));
            }
        }
        Ok(config)
    }
}

/// An invalid configuration field, caught before anything reaches the OS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    EmptyName,
    /// A relay has neither an HTTP/3 nor an HTTP/2 URL.
    NoRelayUrl,
    /// Relay and DNS-over-HTTPS URLs must be `https://`.
    NotHttps(String),
    EmptyHeaderName,
    EmptyIdentity,
    InvalidDomain(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyName => f.write_str("the configuration name is empty"),
            Self::NoRelayUrl => f.write_str("a relay needs an HTTP/3 or an HTTP/2 URL"),
            Self::NotHttps(url) => write!(f, "`{url}` is not an https:// URL"),
            Self::EmptyHeaderName => f.write_str("an HTTP header name is empty"),
            Self::EmptyIdentity => f.write_str("the client identity is empty"),
            Self::InvalidDomain(domain) => write!(f, "`{domain}` is not a domain name"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// The installed configuration as the system sees it.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RelayStatus {
    pub installed: bool,
    /// `isEnabled`: the relay applies (subject to its rules).
    pub enabled: bool,
}

/// What this OS version supports.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RelayCapabilities {
    /// `NERelayManager`: iOS 17+.
    pub relays: bool,
    /// [`Relay::last_errors`](crate::Relay::last_errors): iOS 18+.
    pub last_errors: bool,
}

/// Failures of the [`Relay`](crate::Relay) contract.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RelayError {
    /// No configuration is installed.
    NotInstalled,
    /// `NERelayManagerError.configurationInvalid` (or an unparsable URL).
    InvalidConfig(String),
    /// `configurationDisabled`: the person turned it off.
    Disabled,
    /// `configurationStale`: changed elsewhere; load and apply again.
    Stale,
    /// `configurationCannotBeRemoved` (installed by a profile).
    CannotBeRemoved,
    /// Not on this OS or version; the text names what is missing.
    Unsupported(String),
    Platform(String),
}

impl fmt::Display for RelayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled => f.write_str("no relay configuration is installed"),
            Self::InvalidConfig(detail) => write!(f, "invalid relay configuration: {detail}"),
            Self::Disabled => f.write_str("the relay configuration is disabled"),
            Self::Stale => f.write_str("the relay configuration changed elsewhere"),
            Self::CannotBeRemoved => f.write_str("the relay configuration cannot be removed"),
            Self::Unsupported(what) => write!(f, "unsupported: {what}"),
            Self::Platform(detail) => write!(f, "relay error: {detail}"),
        }
    }
}

impl std::error::Error for RelayError {}

impl RelayError {
    /// Recover the typed domain error from a failed client call.
    ///
    /// # Errors
    /// Hands back `err` unchanged when it is a transport failure or
    /// carries bytes that do not decode as a [`RelayError`].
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

/// Lossy: transport failures flatten into [`RelayError::Platform`].
impl From<IstmoError> for RelayError {
    fn from(err: IstmoError) -> Self {
        Self::try_from_istmo(err).unwrap_or_else(|err| Self::Platform(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_valid_config() {
        let config = RelayConfig::builder(
            "Example relay",
            RelayServer::http3("https://relay.example.com/")
                .with_http2("https://relay.example.com/")
                .header("Proxy-Authorization", "Bearer t"),
        )
        .match_domain("example.com")
        .build()
        .unwrap();
        assert_eq!(config.relays().len(), 1);
    }

    #[test]
    fn rejects_invalid_fields() {
        let relay = || RelayServer::http3("https://relay.example.com/");
        let err = |b: RelayConfigBuilder| b.build().unwrap_err();
        assert_eq!(
            err(RelayConfig::builder(" ", relay())),
            ConfigError::EmptyName
        );
        assert_eq!(
            err(RelayConfig::builder("n", RelayServer::http2("http://x/"))),
            ConfigError::NotHttps("http://x/".into())
        );
        assert_eq!(
            err(RelayConfig::builder("n", relay().header("", "v"))),
            ConfigError::EmptyHeaderName
        );
        assert_eq!(
            err(RelayConfig::builder("n", relay()).exclude_domain("a b")),
            ConfigError::InvalidDomain("a b".into())
        );
        let no_url = RelayServer::empty().doh("https://dns.example/");
        assert_eq!(
            err(RelayConfig::builder("n", no_url)),
            ConfigError::NoRelayUrl
        );
    }
}
