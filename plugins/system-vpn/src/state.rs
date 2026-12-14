//! Status, failures, capabilities and errors of the
//! [`SystemVpn`](crate::SystemVpn) contract.

use std::fmt;

use istmo_core::IstmoError;
use istmo_macros::message;

/// Whether the person accepted the profile.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Consent {
    Granted,
    /// The person declined the system prompt.
    Denied,
}

/// Lifecycle of the system VPN.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SystemVpnStatus {
    /// No profile is installed (iOS `invalid`, Android no provisioned
    /// profile).
    NotInstalled,
    Disconnected,
    Connecting,
    Connected,
    /// iOS: connected, recovering from a network change.
    Reasserting,
    Disconnecting,
    /// Android 13+ `STATE_FAILED`: the platform gave up and will not
    /// retry.
    Failed,
    /// Android 11 and 12 cannot report the state of a provisioned
    /// profile.
    Unknown,
}

/// What went wrong, as precisely as the platform says.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FailureKind {
    /// An IKEv2 notify error type (RFC 7296 §3.10.1, the IANA registry):
    /// Android `CATEGORY_EVENT_IKE_ERROR` codes.
    Ike(u32),
    /// iOS `authenticationFailed`; IKE `AUTHENTICATION_FAILED` (24) on
    /// Android is reported as [`Self::Ike`].
    AuthenticationFailed,
    /// iOS `clientCertificateInvalid` / `clientCertificateNotYetValid` /
    /// `clientCertificateExpired`.
    CertificateInvalid,
    /// The server name did not resolve.
    UnknownHost,
    /// The server did not answer.
    Timeout,
    /// The network under the VPN went away.
    NetworkLost,
    /// Any other I/O failure on the underlying network.
    NetworkIo,
    /// Anything else, as the platform worded it.
    Other(String),
}

/// A failure the platform reported.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Failure {
    pub kind: FailureKind,
    /// Android `ERROR_CLASS_RECOVERABLE`: the platform retries with
    /// backoff. Always `false` on iOS.
    pub recoverable: bool,
}

/// Why the VPN last went down.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DisconnectCause {
    /// The app stopped it.
    Requested,
    /// The person turned it off or chose another VPN (Android
    /// `CATEGORY_EVENT_DEACTIVATED_BY_USER`).
    DeactivatedByUser,
    Failed(Failure),
}

/// [`SystemVpnStatus`] plus what the platform adds to it.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SystemVpnState {
    pub status: SystemVpnStatus,
    /// Android 13+: the session key of the running profile
    /// (`VpnProfileState.getSessionId`).
    pub session: Option<String>,
    /// Android 13+: the person made this VPN always-on.
    pub always_on: Option<bool>,
    /// Android 13+: always-on with lockdown (no traffic outside the VPN).
    pub lockdown: Option<bool>,
    /// Set when the platform reported why it last went down (iOS 16+
    /// `fetchLastDisconnectError`; Android 13+ events).
    pub cause: Option<DisconnectCause>,
}

/// What this platform supports.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one independent capability per flag"
)]
pub struct SystemVpnCapabilities {
    /// [`VpnProtocol::Ikev2`](crate::VpnProtocol::Ikev2): iOS, Android
    /// 11+ with `FEATURE_IPSEC_TUNNELS`.
    pub ikev2: bool,
    /// [`VpnProtocol::IpSec`](crate::VpnProtocol::IpSec): iOS.
    pub ipsec: bool,
    /// [`SystemVpn::set_on_demand`](crate::SystemVpn::set_on_demand): iOS.
    pub on_demand: bool,
    /// [`SystemVpnState`] tracks the profile (iOS; Android 13+).
    pub state: bool,
    /// [`DisconnectCause`] is reported (iOS 16+; Android 13+).
    pub disconnect_cause: bool,
    /// [`NetworkOptions::exclude_local_networks`](crate::NetworkOptions::exclude_local_networks)
    /// is honoured (iOS 14.2+; Android 13+).
    pub exclude_local_networks: bool,
}

/// One iOS `NEOnDemandRule` condition.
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
    /// Leave the VPN as it is.
    Ignore,
}

/// One iOS `NEOnDemandRule`; the first matching rule wins.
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

/// iOS on-demand connection.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OnDemand {
    pub enabled: bool,
    pub rules: Vec<OnDemandRule>,
}

impl OnDemand {
    /// Keep the VPN up on every network.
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

    #[must_use]
    pub const fn disabled() -> Self {
        Self {
            enabled: false,
            rules: Vec::new(),
        }
    }
}

/// Failures of the [`SystemVpn`](crate::SystemVpn) contract.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SystemVpnError {
    /// No profile is installed; call
    /// [`SystemVpn::install`](crate::SystemVpn::install).
    NotInstalled,
    /// Android: the person has not accepted the profile (or withdrew).
    ConsentRequired,
    /// Android: the consent dialog needs an activity and none is alive.
    NoActivity,
    /// The platform rejected the profile (Android `IllegalArgumentException`,
    /// iOS `configurationInvalid`, an unreadable PKCS#12, …).
    InvalidProfile(String),
    /// The feature or field does not exist on this platform or OS
    /// version; the text names it.
    Unsupported(String),
    /// Android: user or device settings forbid it (`SecurityException`).
    NotAllowed(String),
    /// The platform API failed.
    Platform(String),
}

impl fmt::Display for SystemVpnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled => f.write_str("no system VPN profile is installed"),
            Self::ConsentRequired => f.write_str("the VPN profile has not been accepted"),
            Self::NoActivity => f.write_str("no activity to show the VPN consent dialog"),
            Self::InvalidProfile(detail) => write!(f, "invalid VPN profile: {detail}"),
            Self::Unsupported(what) => write!(f, "unsupported on this platform: {what}"),
            Self::NotAllowed(detail) => write!(f, "not allowed: {detail}"),
            Self::Platform(detail) => write!(f, "system VPN error: {detail}"),
        }
    }
}

impl std::error::Error for SystemVpnError {}

impl SystemVpnError {
    /// Recover the typed domain error from a failed client call.
    ///
    /// # Errors
    /// Hands back `err` unchanged when it is a transport failure or
    /// carries bytes that do not decode as a [`SystemVpnError`].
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

/// Lossy: transport failures flatten into [`SystemVpnError::Platform`].
impl From<IstmoError> for SystemVpnError {
    fn from(err: IstmoError) -> Self {
        Self::try_from_istmo(err).unwrap_or_else(|err| Self::Platform(err.to_string()))
    }
}
