//! Mobile VPN and network extension points for
//! [`istmo`](https://docs.rs/istmo), one cargo feature per OS capability.
//! An app only gets the native pieces (entitlements, manifest entries,
//! services, Swift / Kotlin sources, extension targets) of the features it
//! enables:
//!
//! | Feature | Rust | iOS | Android |
//! | ------- | ---- | --- | ------- |
//! | `tunnel` (default) | crate root | `NEPacketTunnelProvider` extension, `packet-tunnel-provider` | `VpnService` (`IstmoVpnService`) |
//! | `tunnel-process` | crate root | — | `IstmoVpnService` in a process of its own (`:tunnel`) |
//! | `system-vpn` | `system_vpn` | `NEVPNManager` IKEv2 / IPsec, Personal VPN `allow-vpn` | `VpnManager` + `Ikev2VpnProfile` |
//! | `relay` | `relay` | `NERelayManager`, `relay` | — |
//! | `dns-settings` | `dns_settings` | `NEDNSSettingsManager`, `dns-settings` | — (reads Private DNS state) |
//! | `app-proxy` | `flow_proxy` | `NEAppProxyProvider` extension, `app-proxy-provider` | — |
//! | `dns-proxy` | `flow_proxy` | `NEDNSProxyProvider` extension, `dns-proxy` | — |
//!
//! ```toml
//! # Only system-wide encrypted DNS: no VpnService, no packet tunnel.
//! istmo-vpn = { version = "…", default-features = false, features = ["dns-settings"] }
//! ```
//!
//! [`OnDemand`] rules and [`StopReason`] are shared by the features that
//! use them.
//!
//! [`packet`] (IP header views, checksums, GSO / GRO) and [`IpPrefix`]
//! are pure Rust and built on every target whatever the features, so a
//! packet engine in the Android `VpnService` or the iOS packet tunnel
//! extension uses the same code as a desktop client service.
//!
//! On Linux, macOS and Windows the `desktop` module (no feature: always
//! built on those targets, never on mobile) provides the tunnel device,
//! addresses and routes, and system DNS routing of a VPN client service.
//!
//! # Packet tunnel (`tunnel`)
//!
//! Three contracts, one per process role:
//!
//! | Contract | Rust side | Lives in | Purpose |
//! | -------- | --------- | -------- | ------- |
//! | [`Vpn`] (`istmo.vpn`) | [`VpnClient`] | app process | consent, VPN profile, start / stop, status, on-demand |
//! | [`Tunnel`] (`istmo.vpn.tunnel`) | [`TunnelClient`] | tunnel process | interface settings, tunnel fd, `protect`, underlay changes |
//! | [`TunnelHandler`] (`istmo.vpn.handler`) | implemented by the app | tunnel process | the OS starts and stops the tunnel |
//!
//! The tunnel process is the Network Extension process on iOS (a packet
//! tunnel provider target that links its own Rust static library). On
//! Android it is the app process (the plugin's `IstmoVpnService` runs
//! there), or with `tunnel-process` a process of its own that loads the
//! app's Rust library headless, so the app's process can end while the
//! tunnel runs. [`Vpn`] reaches the service through a binder link either
//! way: the Rust API does not change, but Rust code in the tunnel process
//! shares no memory with the app's and has no [`VpnClient`] there.
//!
//! # Flow
//!
//! 1. App process: [`Vpn::prepare`] asks for consent (Android
//!    `VpnService.prepare`, iOS saving a `NETunnelProviderManager`, which
//!    shows the "Add VPN Configurations" prompt).
//! 2. App process: [`Vpn::start`] with opaque `options` bytes.
//! 3. Tunnel process: the native side calls [`TunnelHandler::start`] with
//!    those bytes and a [`StartTrigger`]. Always-on (Android) and
//!    on-demand (iOS) starts carry no bytes; the handler loads its own
//!    state.
//! 4. The handler calls `TunnelClient::open` with a validated
//!    [`TunnelConfig`] and gets a `TunDevice`: on Android the descriptor
//!    `Builder.establish()` returned, detached and owned by Rust; on iOS
//!    the provider's `utun` socket, borrowed, or (when it cannot be found,
//!    or with `PacketPath::PacketFlow`) one end of a socket pair the
//!    provider's `packetFlow` is pumped through.
//! 5. The handler protects its underlay UDP socket with
//!    `TunnelClient::protect_socket` (Android `VpnService.protect`; a
//!    no-op on iOS, where the provider's own sockets never enter the
//!    tunnel) and moves packets. Socket hooks that cannot await protect
//!    through a `ProtectHandle` (`TunnelClient::protect_handle`), which
//!    calls `VpnService.protect` through JNI on the calling thread.
//! 6. Underlay changes arrive on [`Tunnel::underlay`]; the handler
//!    re-protects or calls `TunnelClient::open` again to apply new
//!    settings (Android re-establishes, iOS calls
//!    `setTunnelNetworkSettings` on the same interface).
//! 7. The OS stops the tunnel through [`TunnelHandler::stop`] with a
//!    [`StopReason`] (revoked, superseded, requested, …); the handler can
//!    end it itself with [`Tunnel::stop`]. iOS sleep and wake arrive on
//!    [`TunnelHandler::lifecycle`].
//!
//! The app and the tunnel talk both ways: [`Vpn::send_message`] →
//! [`TunnelHandler::app_message`] (with an answer), [`Tunnel::send_to_app`]
//! → [`Vpn::tunnel_messages`]. A tunnel the OS starts without the app reads
//! the profile's bytes with [`Tunnel::provider_configuration`].
//!
//! # Platforms
//!
//! Every Android `VpnService` / `VpnService.Builder` option and every iOS
//! `NEPacketTunnelNetworkSettings` / `NETunnelProviderProtocol` /
//! `NEOnDemandRule` setting has a typed home here. What one platform
//! cannot do fails with [`VpnError::Unsupported`] /
//! [`TunnelError::Unsupported`], or is ignored when it is only a label;
//! [`TunnelConfig`] and [`ProfileRouting`] list which, with the OS
//! versions, and [`Vpn::capabilities`] answers at run time.
//!
//! # Wiring
//!
//! App process (and, on Android, the tunnel):
//!
//! ```ignore
//! istmo::runtime!(
//!     plugins: [istmo_vpn::VpnClient, istmo_vpn::TunnelClient],
//!     hosts: [istmo_vpn::TunnelHandler => MyTunnel::default()],
//! );
//! ```
//!
//! On iOS the app keeps `VpnClient` and the extension's static library
//! wires `TunnelClient` + `hosts: [TunnelHandler => …]`. `istmo-build`
//! generates the extension target from the app's
//! `[[app.ios_extension]] point = "packet-tunnel"`; see
//! `templates/ios-packet-tunnel/README.md`.

#![doc(html_root_url = "https://docs.rs/istmo-vpn")]

mod on_demand;
pub mod packet;
mod prefix;
mod stop;

#[cfg(feature = "tunnel")]
mod app;
#[cfg(feature = "tunnel")]
mod background;
#[cfg(feature = "tunnel")]
mod config;
#[cfg(all(feature = "tunnel", unix))]
mod device;
#[cfg(feature = "tunnel")]
mod handler;
#[cfg(feature = "tunnel")]
mod security;
#[cfg(feature = "tunnel")]
mod tunnel;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub mod desktop;
#[cfg(feature = "dns-settings")]
pub mod dns_settings;
#[cfg(feature = "flow-proxy")]
pub mod flow_proxy;
#[cfg(feature = "relay")]
pub mod relay;
#[cfg(feature = "system-vpn")]
pub mod system_vpn;

pub use on_demand::{
    EvaluateAction, EvaluateConnectionRule, InterfaceMatch, OnDemand, OnDemandAction, OnDemandRule,
};
pub use prefix::{IpPrefix, PrefixError};
pub use stop::StopReason;

#[cfg(feature = "tunnel")]
pub use app::{
    AlwaysOn, Consent, DisconnectCause, ProfileRouting, VpnCapabilities, VpnError, VpnProfile,
    VpnState, VpnStatus,
};
#[cfg(feature = "tunnel")]
pub use background::{BatteryOptimization, ForegroundNotification};
#[cfg(feature = "tunnel")]
pub use config::{
    AppFilter, ConfigError, DnsConfig, DnsTransport, Established, IpAddress, IpFamily, IpNet,
    ProxyConfig, ProxyCredentials, ProxyMode, ProxyServer, ProxyServers, TunnelConfig,
    TunnelConfigBuilder, TunnelError, UnderlayKind, UnderlayPath,
};
#[cfg(all(feature = "tunnel", feature = "tokio", unix))]
pub use device::TokioTunDevice;
#[cfg(all(feature = "tunnel", unix))]
pub use device::{Framing, OpenError, PacketPath, ProtectError, ProtectHandle, TunDevice};
#[cfg(feature = "tunnel")]
pub use handler::{LifecycleEvent, StartTrigger};
#[cfg(feature = "tunnel")]
pub use security::{DeviceSecurity, ProcessExit};
#[cfg(feature = "tunnel")]
pub use tunnel::*;
