//! System-wide encrypted DNS without a VPN, for
//! [`istmo`](https://docs.rs/istmo): iOS `NEDNSSettingsManager` (iOS 14+)
//! installs a DNS-over-HTTPS or DNS-over-TLS resolver for the whole
//! device, optionally limited to some domains or networks.
//!
//! | | iOS 14+ | Android |
//! |---|---|---|
//! | [`DnsSettings`] | `NEDNSSettingsManager.shared()` | not a target: apps cannot set Private DNS |
//!
//! The person enables the installed configuration in Settings; the app
//! only reads [`DnsSettingsStatus::enabled`]. The plugin adds the Network
//! Extension entitlement value `dns-settings` to the app.
//!
//! On Android, the system Private DNS setting is not writable by apps
//! (`WRITE_SECURE_SETTINGS` is a signature / privileged permission); only a
//! device owner can set it, through
//! `DevicePolicyManager.setGlobalPrivateDnsModeSpecifiedHost`. Apps that
//! need their own resolver on Android run it inside a `VpnService`
//! (`istmo-vpn`), whose DNS servers the system then uses.
//!
//! ```ignore
//! use istmo_dns_settings::{DnsSettingsClient, DnsSettingsConfig, DnsTransport};
//!
//! let config = DnsSettingsConfig::builder(
//!     "Example DNS",
//!     DnsTransport::Https("https://dns.example.com/dns-query".into()),
//! )
//! .server("192.0.2.53".parse()?)
//! .build()?;
//! let status = DnsSettingsClient::acquire()?.install(config).await?;
//! if !status.enabled {
//!     // ask the person to turn it on in Settings
//! }
//! ```

#![doc(html_root_url = "https://docs.rs/istmo-dns-settings")]

mod config;

pub use config::{
    ConfigError, DnsSettingsCapabilities, DnsSettingsConfig, DnsSettingsConfigBuilder,
    DnsSettingsError, DnsSettingsStatus, DnsTransport, InterfaceMatch, OnDemandAction,
    OnDemandRule,
};

use istmo_macros::plugin;

/// Wire identifier of the [`DnsSettings`] contract.
pub const DNS_SETTINGS_PLUGIN_ID: &str = "istmo.dns_settings";

/// The app's system DNS configuration. Hosted natively in the app process
/// (iOS only).
#[plugin(name = "istmo.dns_settings", crate = "::istmo_core")]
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
}
