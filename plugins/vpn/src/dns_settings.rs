//! System-wide encrypted DNS without a VPN (feature `dns-settings`).
//!
//! iOS `NEDNSSettingsManager` (iOS 14+) installs a DNS-over-HTTPS or
//! DNS-over-TLS resolver for the whole device, optionally limited to some
//! domains or networks; Android reports its Private DNS state.
//!
//! | | iOS 14+ | Android |
//! |---|---|---|
//! | install / status / remove | `NEDNSSettingsManager.shared()` | `Unsupported`: apps cannot set Private DNS |
//! | [`DnsSettings::private_dns`] | `Unsupported` | `LinkProperties.isPrivateDnsActive` / `getPrivateDnsServerName` (9+) |
//!
//! The person enables the installed configuration in Settings; the app
//! only reads [`DnsSettingsStatus::enabled`]. The feature adds the Network
//! Extension entitlement value `dns-settings` to the app.
//!
//! On Android, the system Private DNS setting is not writable by apps
//! (`WRITE_SECURE_SETTINGS` is a signature / privileged permission); only a
//! device owner can set it, through
//! `DevicePolicyManager.setGlobalPrivateDnsModeSpecifiedHost`. Apps that
//! need their own resolver on Android run it inside a `VpnService`
//! (feature `tunnel`), whose DNS servers the system then uses.
//!
//! ```ignore
//! use istmo_vpn::dns_settings::{DnsSettingsClient, DnsSettingsConfig, DnsSettingsTransport};
//!
//! let config = DnsSettingsConfig::builder(
//!     "Example DNS",
//!     DnsSettingsTransport::Https("https://dns.example.com/dns-query".into()),
//! )
//! .server("192.0.2.53".parse()?)
//! .build()?;
//! let status = DnsSettingsClient::acquire()?.install(config).await?;
//! if !status.enabled {
//!     // ask the person to turn it on in Settings
//! }
//! ```

mod config;

pub use config::{
    ConfigError, DnsSettingsCapabilities, DnsSettingsConfig, DnsSettingsConfigBuilder,
    DnsSettingsError, DnsSettingsStatus, DnsSettingsTransport, PrivateDns,
};

use istmo_macros::plugin;

/// Wire identifier of the [`DnsSettings`] contract.
pub const DNS_SETTINGS_PLUGIN_ID: &str = "istmo.vpn.dns_settings";

/// The app's system DNS configuration. Hosted natively in the app process
/// (iOS only).
#[plugin(name = "istmo.vpn.dns_settings", crate = "::istmo_core")]
pub trait DnsSettings {
    /// What this OS version supports.
    async fn capabilities(&self) -> DnsSettingsCapabilities;

    /// Install or replace the configuration. It stays off until the
    /// person enables it in Settings.
    async fn install(
        &self,
        config: DnsSettingsConfig,
    ) -> Result<DnsSettingsStatus, DnsSettingsError>;

    /// The installed configuration's status. `NEDNSSettingsManager`
    /// documents no change notification: read it again when the app
    /// returns to the foreground.
    async fn status(&self) -> Result<DnsSettingsStatus, DnsSettingsError>;

    /// Remove the configuration (`removeFromPreferences`).
    async fn remove(&self) -> Result<(), DnsSettingsError>;

    /// Android 9+: the system Private DNS state of the default network.
    /// iOS exposes no system DNS state: [`DnsSettingsError::Unsupported`].
    async fn private_dns(&self) -> Result<PrivateDns, DnsSettingsError>;
}
