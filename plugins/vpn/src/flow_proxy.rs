//! iOS flow-level proxy providers (features `app-proxy` and `dns-proxy`).
//!
//! `NEAppProxyProvider` (per-app VPN) and `NEDNSProxyProvider`, with
//! every TCP and UDP flow handed to Rust as a framed socket. Each feature
//! adds its entitlement value (`app-proxy-provider`, `dns-proxy`) and its
//! extension point; both bring the contracts below.
//!
//! | Contract | Rust | Process | iOS |
//! |---|---|---|---|
//! | [`FlowProxy`] (`istmo.vpn.flow_proxy`) | `FlowProxyClient` | app | `NEAppProxyProviderManager` (read only), `NEDNSProxyManager` |
//! | [`ProxyProvider`] (`istmo.vpn.flow_proxy.provider`) | `ProxyProviderClient` | extension | `cancelProxyWithError` |
// The flow bridge exists on unix targets only: linked there, plain text
// elsewhere.
#![cfg_attr(
    unix,
    doc = "| [`ProxyHandler`] (`istmo.vpn.flow_proxy.handler`) | [`FlowBridge`] over your [`FlowHandler`] | extension | called by `IstmoAppProxyProvider` / `IstmoDNSProxyProvider` |"
)]
#![cfg_attr(
    not(unix),
    doc = "| [`ProxyHandler`] (`istmo.vpn.flow_proxy.handler`) | `FlowBridge` over your `FlowHandler` | extension | called by `IstmoAppProxyProvider` / `IstmoDNSProxyProvider` |"
)]
//!
//! # Deployment limits (Apple TN3134)
//!
//! * **App proxy**: managed devices only. Configurations come only from
//!   `com.apple.vpn.managed.applayer` MDM payloads and apply to the apps
//!   per-app VPN rules name; an app cannot create one, so [`FlowProxy`]
//!   only lists them.
//! * **DNS proxy**: supervised devices (iOS 11+), or per-app on managed
//!   devices (iOS 16+). The app installs the configuration with
//!   [`FlowProxy::install_dns_proxy`]; elsewhere the system refuses it.
//!
//! Android has neither: per-app routing and DNS interception there go
//! through a `VpnService` (feature `tunnel`). These contracts do not
//! target Android.
//!
//! Each provider is its own app extension with its own Rust static
//! library. `istmo-build` generates the target from the app's
//! `[[app.ios_extension]] point = "app-proxy"` / `"dns-proxy"`; see
//! `templates/ios-flow-proxy/README.md`.

#[cfg(unix)]
mod flow;
mod types;

#[cfg(unix)]
pub use flow::{
    Datagram, Flow, FlowBridge, FlowHandler, TcpFlow, TcpFlowReader, TcpFlowWriter, UdpFlow,
    UdpFlowReceiver, UdpFlowSender,
};
pub use types::{
    AppProxyInfo, DnsProxyProfile, FlowEndpoint, FlowInfo, FlowProxyCapabilities, FlowTransport,
    ProxyError, ProxyKind, ProxyStatus, SystemDns,
};

use istmo_macros::plugin;

use crate::StopReason;

/// Wire identifier of the app-side [`FlowProxy`] contract.
pub const FLOW_PROXY_PLUGIN_ID: &str = "istmo.vpn.flow_proxy";

/// Wire identifier of the extension-side [`ProxyProvider`] contract.
pub const PROXY_PROVIDER_PLUGIN_ID: &str = "istmo.vpn.flow_proxy.provider";

/// Wire identifier of the Rust-hosted [`ProxyHandler`].
pub const PROXY_HANDLER_PLUGIN_ID: &str = "istmo.vpn.flow_proxy.handler";

/// The proxy configurations, as the app sees them. Hosted natively in the
/// app process.
#[plugin(name = "istmo.vpn.flow_proxy", crate = "::istmo_core")]
pub trait FlowProxy {
    /// What this OS supports. Never shows UI.
    async fn capabilities(&self) -> FlowProxyCapabilities;

    /// The app proxy configurations MDM installed for this app's
    /// extensions (`NEAppProxyProviderManager.loadAllFromPreferences`).
    async fn app_proxies(&self) -> Result<Vec<AppProxyInfo>, ProxyError>;

    /// Install or replace the DNS proxy configuration and enable it
    /// (`NEDNSProxyManager.shared()`). Apple supports DNS proxies only on
    /// supervised devices, or per-app on managed ones (iOS 16+).
    async fn install_dns_proxy(&self, profile: DnsProxyProfile) -> Result<ProxyStatus, ProxyError>;

    /// The DNS proxy configuration's status.
    async fn dns_proxy_status(&self) -> Result<ProxyStatus, ProxyError>;

    /// Remove the DNS proxy configuration.
    async fn remove_dns_proxy(&self) -> Result<(), ProxyError>;
}

/// The running provider, hosted natively in the extension process.
#[plugin(name = "istmo.vpn.flow_proxy.provider", crate = "::istmo_core")]
pub trait ProxyProvider {
    /// Stop the provider from inside (`cancelProxyWithError`). The handler
    /// still gets `FlowHandler::stop`.
    async fn stop(&self, error: Option<String>) -> Result<(), ProxyError>;

    /// The system's resolvers, for a DNS proxy forwarding upstream
    /// (`NEDNSProxyProvider.systemDNSSettings`). They change with the
    /// network: read them again when a forward fails.
    /// [`ProxyError::NotInstalled`] when no DNS proxy runs in this process
    /// (an app proxy has no such setting).
    async fn system_dns(&self) -> Result<Vec<SystemDns>, ProxyError>;
}

/// The provider's owner, implemented in Rust (through `FlowBridge`) and
/// called by the native provider in the extension process.
///
/// The native side encodes these calls by hand (no generated client), so
/// argument types and order are part of the wire contract pinned by
/// `tests/flow_proxy_wire.rs`.
#[plugin(name = "istmo.vpn.flow_proxy.handler", crate = "::istmo_core")]
pub trait ProxyHandler {
    /// The system starts the provider (`startProxy`). The provider
    /// reports started when this returns, failed on an error.
    async fn start(&self, kind: ProxyKind, options: Vec<u8>) -> Result<(), ProxyError>;

    /// The system stops the provider (`stopProxy`).
    async fn stop(&self, kind: ProxyKind, reason: StopReason);

    /// A new flow: returns the descriptor of the native end of its socket
    /// pair, which the native side adopts.
    async fn open_flow(&self, flow: FlowInfo) -> Result<i32, ProxyError>;
}
