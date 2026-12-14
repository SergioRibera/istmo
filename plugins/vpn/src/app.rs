//! Wire types of the app-side [`Vpn`](crate::Vpn) contract.

use std::fmt;

use istmo_core::IstmoError;
use istmo_macros::message;

/// The system VPN profile the app installs (iOS `NETunnelProviderManager`).
/// Android has no profile and ignores it.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VpnProfile {
    /// Name shown in the system VPN settings (`localizedDescription`).
    pub name: String,
    /// "Server" line of the system VPN settings (`serverAddress`); any
    /// text identifying the network, such as the coordinator's host name.
    pub server: String,
    /// Bundle id of the packet tunnel extension. `None` uses
    /// `<app bundle id>.tunnel`.
    pub provider_bundle_id: Option<String>,
}

impl VpnProfile {
    /// A profile named `name`, showing `server`, for the default
    /// extension bundle id.
    #[must_use]
    pub fn new(name: impl Into<String>, server: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            server: server.into(),
            provider_bundle_id: None,
        }
    }

    /// Use the packet tunnel extension `bundle_id`.
    #[must_use]
    pub fn provider_bundle_id(mut self, bundle_id: impl Into<String>) -> Self {
        self.provider_bundle_id = Some(bundle_id.into());
        self
    }
}

/// Whether the app may start the tunnel.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Consent {
    /// The tunnel can start without asking.
    Granted,
    /// [`Vpn::prepare`](crate::Vpn::prepare) must ask first. On Android
    /// this also covers a person who declined before: the OS does not
    /// tell the two apart.
    Required,
    /// The person declined the prompt just shown.
    Denied,
}

/// Lifecycle of the tunnel as the OS reports it.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VpnStatus {
    /// No usable profile or consent (iOS `invalid`; Android before
    /// consent).
    Invalid,
    Disconnected,
    Connecting,
    Connected,
    /// Connected, recovering from an underlay change (iOS `reasserting`).
    Reasserting,
    Disconnecting,
}

/// Why the tunnel last went down.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DisconnectCause {
    /// The app or the person stopped it.
    Requested,
    /// The OS took the VPN away: another VPN app started, consent was
    /// withdrawn, or the profile was disabled or removed.
    Revoked,
    /// The tunnel failed; the text is the handler's or the platform's
    /// error.
    Failed(String),
}

/// [`VpnStatus`] plus why it last disconnected.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VpnState {
    pub status: VpnStatus,
    /// Set while disconnected, when the platform reports a cause (iOS 16+
    /// `fetchLastDisconnectError`; Android always).
    pub cause: Option<DisconnectCause>,
}

/// What the platform supports.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one independent capability per flag"
)]
pub struct VpnCapabilities {
    /// App-set on-demand rules (iOS).
    pub on_demand: bool,
    /// A system always-on setting the app can open (Android).
    pub always_on_settings: bool,
    /// [`TunnelConfigBuilder::exclude`](crate::TunnelConfigBuilder::exclude)
    /// is honoured (iOS; Android 13+).
    pub excluded_routes: bool,
    /// [`DnsConfig::match_domains`](crate::DnsConfig::match_domains) limit
    /// which names use the tunnel's resolvers (iOS). Android sends every
    /// query to them.
    pub split_dns: bool,
}

/// When an [`OnDemandRule`] applies.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InterfaceMatch {
    Any,
    Wifi,
    Cellular,
    Ethernet,
}

/// What an [`OnDemandRule`] does when it matches.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OnDemandAction {
    Connect,
    Disconnect,
    /// Leave the tunnel as it is.
    Ignore,
}

/// One iOS `NEOnDemandRule`; rules are evaluated in order, the first
/// match wins.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OnDemandRule {
    pub action: OnDemandAction,
    pub interface: InterfaceMatch,
    /// Wi-Fi network names the rule is limited to; empty matches any.
    pub ssids: Vec<String>,
    /// Search domains of the current network the rule is limited to;
    /// empty matches any.
    pub dns_domains: Vec<String>,
}

impl OnDemandRule {
    /// A rule doing `action` on `interface`, for any network name.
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

/// On-demand connection (iOS).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OnDemand {
    pub enabled: bool,
    pub rules: Vec<OnDemandRule>,
}

impl OnDemand {
    /// Keep the tunnel up on every network.
    #[must_use]
    pub fn always() -> Self {
        Self {
            enabled: true,
            rules: vec![OnDemandRule::new(
                OnDemandAction::Connect,
                InterfaceMatch::Any,
            )],
        }
    }

    /// No on-demand connection.
    #[must_use]
    pub const fn disabled() -> Self {
        Self {
            enabled: false,
            rules: Vec::new(),
        }
    }
}

/// Failures of the [`Vpn`](crate::Vpn) contract.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum VpnError {
    /// [`Vpn::prepare`](crate::Vpn::prepare) has not been granted.
    ConsentRequired,
    /// Android: consent needs an activity to show the dialog and none is
    /// alive.
    NoActivity,
    /// iOS: no VPN profile is installed; call
    /// [`Vpn::prepare`](crate::Vpn::prepare).
    NotConfigured,
    /// The platform has no such feature.
    Unsupported(String),
    /// The platform API failed.
    Platform(String),
}

impl fmt::Display for VpnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConsentRequired => f.write_str("VPN consent has not been granted"),
            Self::NoActivity => f.write_str("no activity to show the VPN consent dialog"),
            Self::NotConfigured => f.write_str("no VPN profile is installed"),
            Self::Unsupported(what) => write!(f, "unsupported on this platform: {what}"),
            Self::Platform(detail) => write!(f, "VPN platform error: {detail}"),
        }
    }
}

impl std::error::Error for VpnError {}

impl VpnError {
    /// Recover the typed domain error from a failed client call.
    ///
    /// # Errors
    /// Hands back `err` unchanged when it is a transport failure or
    /// carries bytes that do not decode as a [`VpnError`].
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

/// Lossy: transport failures flatten into [`VpnError::Platform`].
impl From<IstmoError> for VpnError {
    fn from(err: IstmoError) -> Self {
        Self::try_from_istmo(err).unwrap_or_else(|err| Self::Platform(err.to_string()))
    }
}
