//! Wire types of the flow proxy contracts.

use std::fmt;

use istmo_core::IstmoError;
use istmo_macros::message;

/// Which provider a call is about.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProxyKind {
    /// `NEAppProxyProvider`: the flows of the apps a per-app VPN rule
    /// (MDM) routes to the provider.
    App,
    /// `NEDNSProxyProvider`: the device's DNS queries.
    Dns,
}

/// Transport of a [`FlowInfo`].
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FlowTransport {
    Tcp,
    Udp,
}

/// A host (name or address literal) and port.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FlowEndpoint {
    pub host: String,
    pub port: u16,
}

impl FlowEndpoint {
    #[must_use]
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
        }
    }
}

impl fmt::Display for FlowEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host.contains(':') {
            write!(f, "[{}]:{}", self.host, self.port)
        } else {
            write!(f, "{}:{}", self.host, self.port)
        }
    }
}

/// A new flow, as the provider received it.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FlowInfo {
    pub kind: ProxyKind,
    pub transport: FlowTransport,
    /// TCP: the destination (`remoteEndpoint`). UDP: unknown until the
    /// first datagram, whose endpoint travels with it.
    pub remote: Option<FlowEndpoint>,
    /// The host name the app connected to, when it used one
    /// (`remoteHostname`, iOS 14.2+).
    pub remote_hostname: Option<String>,
    /// Code signing identifier of the app that opened the flow
    /// (`metaData.sourceAppSigningIdentifier`).
    pub source_app: Option<String>,
}

/// One resolver configuration of the system, as a DNS proxy sees it
/// (`NEDNSProxyProvider.systemDNSSettings`, iOS 11+): where to forward the
/// queries the proxy does not answer itself.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SystemDns {
    /// Resolver addresses (`servers`).
    pub servers: Vec<String>,
    /// `searchDomains`.
    pub search_domains: Vec<String>,
    /// Domains these resolvers are limited to (`matchDomains`); empty for
    /// the default resolvers.
    pub match_domains: Vec<String>,
    /// `domainName`.
    pub domain_name: Option<String>,
}

/// The DNS proxy configuration the app installs
/// (`NEDNSProxyManager.shared()`).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DnsProxyProfile {
    /// Name shown in Settings (`localizedDescription`).
    pub name: String,
    /// Bundle id of the DNS proxy extension. `None` uses
    /// `<app bundle id>.dns-proxy`.
    pub provider_bundle_id: Option<String>,
    /// Bytes handed to [`FlowHandler::start`](crate::flow_proxy::FlowHandler::start)
    /// (`providerConfiguration`).
    pub options: Vec<u8>,
}

impl DnsProxyProfile {
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            provider_bundle_id: None,
            options: Vec::new(),
        }
    }

    #[must_use]
    pub fn provider_bundle_id(mut self, bundle_id: impl Into<String>) -> Self {
        self.provider_bundle_id = Some(bundle_id.into());
        self
    }

    #[must_use]
    pub fn options(mut self, options: impl Into<Vec<u8>>) -> Self {
        self.options = options.into();
        self
    }
}

/// An app proxy configuration an MDM profile installed
/// (`NEAppProxyProviderManager.loadAllFromPreferences`).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AppProxyInfo {
    pub name: Option<String>,
    pub provider_bundle_id: Option<String>,
    pub enabled: bool,
    pub connected: bool,
}

/// A configuration as the system sees it.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProxyStatus {
    pub installed: bool,
    pub enabled: bool,
}

/// What this OS supports.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FlowProxyCapabilities {
    /// App proxy providers exist on iOS 9+, configured only by MDM.
    pub app_proxy: bool,
    /// DNS proxy providers exist on iOS 11+; supervised devices only
    /// (per-app on managed devices from iOS 16).
    pub dns_proxy: bool,
}

/// Failures of the flow proxy contracts.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ProxyError {
    /// No configuration is installed.
    NotInstalled,
    /// The system rejected the configuration (expected for a DNS proxy
    /// on a device that is neither supervised nor managed).
    InvalidConfig(String),
    /// Not on this OS or version; the text names what is missing.
    Unsupported(String),
    /// The handler refused to start or to take a flow.
    Failed(String),
    Platform(String),
}

impl fmt::Display for ProxyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled => f.write_str("no proxy configuration is installed"),
            Self::InvalidConfig(detail) => write!(f, "invalid proxy configuration: {detail}"),
            Self::Unsupported(what) => write!(f, "unsupported: {what}"),
            Self::Failed(detail) => write!(f, "proxy failed: {detail}"),
            Self::Platform(detail) => write!(f, "proxy error: {detail}"),
        }
    }
}

impl std::error::Error for ProxyError {}

impl ProxyError {
    /// Recover the typed domain error from a failed client call.
    ///
    /// # Errors
    /// Hands back `err` unchanged when it is a transport failure or
    /// carries bytes that do not decode as a [`ProxyError`].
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

/// Lossy: transport failures flatten into [`ProxyError::Platform`].
impl From<IstmoError> for ProxyError {
    fn from(err: IstmoError) -> Self {
        Self::try_from_istmo(err).unwrap_or_else(|err| Self::Platform(err.to_string()))
    }
}
