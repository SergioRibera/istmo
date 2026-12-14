//! VPN protocols the mobile OS implements itself, for
//! [`istmo`](https://docs.rs/istmo): the app hands the OS a profile and
//! the OS runs the tunnel. No packet path, no extension, no service.
//!
//! | | iOS | Android |
//! |---|---|---|
//! | Profile store | `NEVPNManager.shared()` ("personal VPN") | `VpnManager.provisionVpnProfile` (API 30+) |
//! | IKEv2 | `NEVPNProtocolIKEv2` | `Ikev2VpnProfile` (API 30+) |
//! | IKEv1 "IPsec" | `NEVPNProtocolIPSec` | unsupported |
//! | Start | `startVPNTunnel()` | `startProvisionedVpnProfileSession` (33+), `startProvisionedVpnProfile` (30–32) |
//! | State | `NEVPNStatusDidChange` | `getProvisionedVpnProfileState` + `VPN_MANAGER_EVENT` (33+) |
//! | On-demand | `onDemandRules` | unsupported (always-on is a system setting) |
//!
//! For a VPN whose data plane is the app's own code, use `istmo-vpn`
//! (packet tunnel) instead; both can live in one app.
//!
//! # Entitlements and manifest
//!
//! * iOS: the plugin adds `com.apple.developer.networking.vpn.api`
//!   (`allow-vpn`, the *Personal VPN* capability) to the app.
//! * Android: no permission and no `VpnService`. The plugin declares
//!   `IstmoVpnManagerEventService`, which the system starts with
//!   `VpnManager` events (13+); it only refreshes [`SystemVpn::states`].
//!
//! # Example
//!
//! ```ignore
//! use istmo_system_vpn::{
//!     Credentials, Ikev2Auth, Ikev2Config, Secret, SystemVpnClient, SystemVpnProfile,
//! };
//!
//! let ikev2 = Ikev2Config::builder(
//!     "vpn.example.com",
//!     "vpn.example.com",
//!     Ikev2Auth::UsernamePassword(Credentials::new("alice", Secret::text(password))),
//! )
//! .build()?;
//! let vpn = SystemVpnClient::acquire()?;
//! vpn.install(SystemVpnProfile::new("Example", ikev2.into())).await?;
//! vpn.start().await?;
//! ```

#![doc(html_root_url = "https://docs.rs/istmo-system-vpn")]

mod profile;
mod state;

pub use profile::{
    ConfigError, Credentials, DeadPeerDetection, DhGroup, Encryption, Identity, Ikev2Auth,
    Ikev2Config, Ikev2ConfigBuilder, Integrity, IpSecAuth, IpSecConfig, IpSecConfigBuilder,
    MIN_MTU, NetworkOptions, Pkcs12Archive, Secret, SecurityAssociation, SystemVpnProfile,
    VpnProtocol,
};
pub use state::{
    Consent, DisconnectCause, Failure, FailureKind, InterfaceMatch, OnDemand, OnDemandAction,
    OnDemandRule, SystemVpnCapabilities, SystemVpnError, SystemVpnState, SystemVpnStatus,
};

use istmo_core::CancelToken;
use istmo_macros::{plugin, stream};

/// Wire identifier of the [`SystemVpn`] contract.
pub const SYSTEM_VPN_PLUGIN_ID: &str = "istmo.system_vpn";

/// The OS-run VPN profile of this app. Hosted natively in the app
/// process.
#[plugin(name = "istmo.system_vpn", crate = "::istmo_core")]
pub trait SystemVpn {
    /// What this platform and OS version support. Never shows UI.
    async fn capabilities(&self) -> SystemVpnCapabilities;

    /// Install `profile`, replacing the app's previous one, and ask the
    /// person to accept it.
    ///
    /// * iOS → `NEVPNManager.shared()`: protocol, `localizedDescription`,
    ///   `isEnabled`, `saveToPreferences`, which shows the "Add VPN
    ///   Configurations" prompt the first time.
    /// * Android → `VpnManager.provisionVpnProfile`; when it returns a
    ///   consent intent, the system dialog runs through the host activity.
    ///
    /// Fields the platform lacks answer [`SystemVpnError::Unsupported`]
    /// (IPsec on Android, a keychain reference on Android, a server root
    /// on iOS, …); fields documented as ignored are dropped silently.
    async fn install(
        &self,
        profile: SystemVpnProfile,
        cancel: CancelToken,
    ) -> Result<Consent, SystemVpnError>;

    /// Connect. Returns the Android 13+ session key (`None` on iOS and
    /// Android 11–12). Progress arrives on [`SystemVpn::states`].
    async fn start(&self) -> Result<Option<String>, SystemVpnError>;

    /// Disconnect.
    async fn stop(&self) -> Result<(), SystemVpnError>;

    /// Delete the profile (iOS `removeFromPreferences`, Android
    /// `deleteProvisionedVpnProfile`) and the keychain items the plugin
    /// stored for it.
    async fn remove(&self) -> Result<(), SystemVpnError>;

    /// The current state.
    async fn state(&self) -> Result<SystemVpnState, SystemVpnError>;

    /// Every state change, starting with the current state.
    #[stream]
    fn states(&self) -> SystemVpnState;

    /// iOS on-demand rules. Android answers
    /// [`SystemVpnError::Unsupported`]: always-on is a system setting.
    async fn set_on_demand(&self, on_demand: OnDemand) -> Result<(), SystemVpnError>;
}
