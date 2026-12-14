//! Wire types of the app-side [`Vpn`](crate::Vpn) contract.

use std::fmt;

use istmo_core::IstmoError;
use istmo_macros::message;

mod on_demand;

pub use on_demand::{
    EvaluateAction, EvaluateConnectionRule, InterfaceMatch, OnDemand, OnDemandAction, OnDemandRule,
};

/// The system VPN profile the app installs (iOS `NETunnelProviderManager`
/// with its `NETunnelProviderProtocol`).
///
/// Android has no profile: it only keeps
/// [`provider_configuration`](Self::provider_configuration), so the
/// tunnel reads the same bytes on both platforms
/// ([`Tunnel::provider_configuration`](crate::Tunnel::provider_configuration)),
/// and ignores everything else.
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
    /// Opaque bytes the tunnel reads when the OS starts it without the
    /// app (on-demand, always-on, the Settings toggle). iOS stores them in
    /// `providerConfiguration`, Android in the app's private storage.
    pub provider_configuration: Vec<u8>,
    /// `username` of the protocol (iOS).
    pub username: Option<String>,
    /// Persistent keychain reference of the password item
    /// (`passwordReference`, iOS).
    pub password_reference: Option<Vec<u8>>,
    /// Persistent keychain reference of the client identity
    /// (`identityReference`, iOS).
    pub identity_reference: Option<Vec<u8>>,
    /// What the system sends through the tunnel (iOS).
    pub routing: ProfileRouting,
    /// Disconnect while the device sleeps (`disconnectOnSleep`, iOS).
    pub disconnect_on_sleep: bool,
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
            provider_configuration: Vec::new(),
            username: None,
            password_reference: None,
            identity_reference: None,
            routing: ProfileRouting::default(),
            disconnect_on_sleep: false,
        }
    }

    /// Use the packet tunnel extension `bundle_id`.
    #[must_use]
    pub fn provider_bundle_id(mut self, bundle_id: impl Into<String>) -> Self {
        self.provider_bundle_id = Some(bundle_id.into());
        self
    }

    /// Bytes the tunnel reads with
    /// [`Tunnel::provider_configuration`](crate::Tunnel::provider_configuration).
    #[must_use]
    pub fn provider_configuration(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.provider_configuration = bytes.into();
        self
    }

    #[must_use]
    pub const fn routing(mut self, routing: ProfileRouting) -> Self {
        self.routing = routing;
        self
    }

    #[must_use]
    pub const fn disconnect_on_sleep(mut self, disconnect: bool) -> Self {
        self.disconnect_on_sleep = disconnect;
        self
    }
}

/// `NEVPNProtocol` routing switches (iOS). `None` keeps the system
/// default; a switch the running iOS does not have fails
/// [`Vpn::prepare`](crate::Vpn::prepare) with
/// [`VpnError::Unsupported`] when set.
///
/// | Field | iOS | Default |
/// |---|---|---|
/// | `include_all_networks` | 14.0 | off |
/// | `exclude_local_networks` | 14.2 | on |
/// | `enforce_routes` | 14.2 | off |
/// | `exclude_cellular_services` | 16.4 | on |
/// | `exclude_apns` | 16.4 | on |
/// | `exclude_device_communication` | 17.4 | system |
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ProfileRouting {
    /// Send nearly all traffic through the tunnel, apps cannot opt out
    /// (`includeAllNetworks`).
    pub include_all_networks: Option<bool>,
    /// With `include_all_networks` or `enforce_routes`, keep LAN traffic
    /// (`AirPlay`, `AirDrop`) out of the tunnel (`excludeLocalNetworks`).
    pub exclude_local_networks: Option<bool>,
    /// The tunnel's routes win over local routes (`enforceRoutes`).
    pub enforce_routes: Option<bool>,
    /// With `include_all_networks`, keep Wi-Fi Calling, MMS, SMS and
    /// Visual Voicemail out (`excludeCellularServices`).
    pub exclude_cellular_services: Option<bool>,
    /// With `include_all_networks`, keep push notifications out
    /// (`excludeAPNs`).
    pub exclude_apns: Option<bool>,
    /// With `include_all_networks`, keep traffic to paired devices out
    /// (`excludeDeviceCommunication`).
    pub exclude_device_communication: Option<bool>,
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

/// [`VpnStatus`] plus why it last disconnected and since when it is up.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VpnState {
    pub status: VpnStatus,
    /// Set while disconnected, when the platform reports a cause (iOS 16+
    /// `fetchLastDisconnectError`; Android always).
    pub cause: Option<DisconnectCause>,
    /// When the tunnel last became connected, in milliseconds since the
    /// Unix epoch (iOS `connectedDate`; Android when the handler's start
    /// returned). Set while connected or reasserting.
    pub connected_since_ms: Option<u64>,
}

/// Android always-on VPN state (`VpnService.isAlwaysOn` /
/// `isLockdownEnabled`, Android 10+), as seen by the running tunnel.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AlwaysOn {
    /// The person picked this app as the always-on VPN.
    pub enabled: bool,
    /// "Block connections without VPN": nothing bypasses the tunnel, not
    /// even while it is down.
    pub lockdown: bool,
}

/// What the platform supports, at the OS version the app runs on.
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
    /// [`Vpn::always_on`](crate::Vpn::always_on) answers (Android 10+).
    pub always_on_state: bool,
    /// [`TunnelConfigBuilder::exclude`](crate::TunnelConfigBuilder::exclude)
    /// is honoured (iOS; Android 13+).
    pub excluded_routes: bool,
    /// [`DnsConfig::match_domains`](crate::DnsConfig::match_domains) limit
    /// which names use the tunnel's resolvers (iOS). Android sends every
    /// query to them.
    pub split_dns: bool,
    /// [`DnsTransport::Https`](crate::DnsTransport::Https) /
    /// [`DnsTransport::Tls`](crate::DnsTransport::Tls) (iOS 14+).
    pub encrypted_dns: bool,
    /// [`TunnelConfigBuilder::apps`](crate::TunnelConfigBuilder::apps)
    /// (Android).
    pub per_app: bool,
    /// [`TunnelConfigBuilder::proxy`](crate::TunnelConfigBuilder::proxy)
    /// with fixed servers (iOS; Android 10+).
    pub http_proxy: bool,
    /// PAC proxies (iOS).
    pub pac_proxy: bool,
    /// [`TunnelConfigBuilder::metered`](crate::TunnelConfigBuilder::metered)
    /// (Android 10+).
    pub metered: bool,
    /// [`ProfileRouting::include_all_networks`] (iOS 14+).
    pub include_all_networks: bool,
    /// [`ProfileRouting::exclude_local_networks`] and
    /// [`ProfileRouting::enforce_routes`] (iOS 14.2+).
    pub enforce_routes: bool,
    /// [`ProfileRouting::exclude_cellular_services`] and
    /// [`ProfileRouting::exclude_apns`] (iOS 16.4+).
    pub exclude_cellular_services: bool,
    /// [`ProfileRouting::exclude_device_communication`] (iOS 17.4+).
    pub exclude_device_communication: bool,
    /// [`VpnState::cause`] reports why the tunnel went down (Android; iOS
    /// 16+).
    pub disconnect_cause: bool,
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
    /// The call needs the running tunnel and none runs.
    NotRunning,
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
            Self::NotRunning => f.write_str("the VPN tunnel is not running"),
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
