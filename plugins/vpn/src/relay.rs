//! iOS network relays (feature `relay`).
//!
//! `NERelayManager` (iOS 17+) sends the app's or the whole system's
//! traffic for chosen domains through HTTP/3 or HTTP/2 MASQUE relays
//! (TCP over `CONNECT`, UDP over `connect-udp`), without a VPN and without
//! an extension.
//!
//! | | iOS 17+ | iOS 14–16 | Android |
//! |---|---|---|---|
//! | [`Relay`] | `NERelayManager.shared()` | `RelayError::Unsupported` | no app API; the plugin does not target Android |
//!
//! The feature adds the Network Extension entitlement value `relay` to the
//! app (`com.apple.developer.networking.networkextension`).
//!
//! ```ignore
//! use istmo_vpn::relay::{RelayClient, RelayConfig, RelayServer};
//!
//! let config = RelayConfig::builder(
//!     "Example relay",
//!     RelayServer::http3("https://relay.example.com/").header("Proxy-Authorization", token),
//! )
//! .match_domain("internal.example.com")
//! .build()?;
//! RelayClient::acquire()?.install(config).await?;
//! ```

mod config;

pub use config::{
    ConfigError, HttpHeader, RelayCapabilities, RelayConfig, RelayConfigBuilder, RelayError,
    RelayIdentity, RelayServer, RelayStatus,
};

use istmo_macros::plugin;

/// Wire identifier of the [`Relay`] contract.
pub const RELAY_PLUGIN_ID: &str = "istmo.vpn.relay";

/// The app's system relay configuration. Hosted natively in the app
/// process (iOS only).
#[plugin(name = "istmo.vpn.relay", crate = "::istmo_core")]
pub trait Relay {
    /// What this OS version supports.
    async fn capabilities(&self) -> RelayCapabilities;

    /// Install or replace the configuration and enable it.
    async fn install(&self, config: RelayConfig) -> Result<RelayStatus, RelayError>;

    /// Turn the installed configuration on or off (`isEnabled`).
    async fn set_enabled(&self, enabled: bool) -> Result<RelayStatus, RelayError>;

    /// The installed configuration's status.
    async fn status(&self) -> Result<RelayStatus, RelayError>;

    /// Remove the configuration (`removeFromPreferences`).
    async fn remove(&self) -> Result<(), RelayError>;

    /// The errors clients hit through the relay in the last `seconds`
    /// (`getLastClientErrors`, iOS 18+), as the system words them.
    async fn last_errors(&self, seconds: u32) -> Result<Vec<String>, RelayError>;
}
