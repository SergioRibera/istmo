//! Mobile VPN entry points for [`istmo`](https://docs.rs/istmo): Android
//! `VpnService` and iOS `NEPacketTunnelProvider`, with the tunnel's packet
//! path handed to Rust.
//!
//! The plugin is three contracts, one per process role:
//!
//! | Contract | Rust side | Lives in | Purpose |
//! | -------- | --------- | -------- | ------- |
//! | [`Vpn`] (`istmo.vpn`) | [`VpnClient`] | app process | consent, VPN profile, start / stop, status, on-demand |
//! | [`Tunnel`] (`istmo.vpn.tunnel`) | [`TunnelClient`] | tunnel process | interface settings, tunnel fd, `protect`, underlay changes |
//! | [`TunnelHandler`] (`istmo.vpn.handler`) | implemented by the app | tunnel process | the OS starts and stops the tunnel |
//!
//! The tunnel process is the app process on Android (the plugin's
//! `IstmoVpnService` runs there) and the Network Extension process on iOS
//! (a packet tunnel provider target that links its own Rust static
//! library).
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
//!    tunnel) and moves packets.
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

mod app;
mod config;
#[cfg(unix)]
mod device;
mod handler;

pub use app::{
    AlwaysOn, Consent, DisconnectCause, EvaluateAction, EvaluateConnectionRule, InterfaceMatch,
    OnDemand, OnDemandAction, OnDemandRule, ProfileRouting, VpnCapabilities, VpnError, VpnProfile,
    VpnState, VpnStatus,
};
pub use config::{
    AppFilter, ConfigError, DnsConfig, DnsTransport, Established, IpAddress, IpFamily, IpNet,
    ProxyConfig, ProxyCredentials, ProxyMode, ProxyServer, ProxyServers, TunnelConfig,
    TunnelConfigBuilder, TunnelError, UnderlayKind, UnderlayPath,
};
#[cfg(unix)]
pub use device::{Framing, OpenError, PacketPath, TunDevice};
pub use handler::{LifecycleEvent, StartTrigger, StopReason};

use istmo_core::CancelToken;
use istmo_macros::{plugin, stream};

/// Wire identifier of the app-side [`Vpn`] contract.
pub const VPN_PLUGIN_ID: &str = "istmo.vpn";

/// Wire identifier of the tunnel-side [`Tunnel`] contract.
pub const TUNNEL_PLUGIN_ID: &str = "istmo.vpn.tunnel";

/// Wire identifier of the Rust-hosted [`TunnelHandler`].
pub const TUNNEL_HANDLER_PLUGIN_ID: &str = "istmo.vpn.handler";

/// The VPN as the app sees it: consent, the system VPN profile, start /
/// stop and status. Hosted natively in the app process.
#[plugin(name = "istmo.vpn", crate = "::istmo_core")]
pub trait Vpn {
    /// What this platform supports. Never shows UI.
    async fn capabilities(&self) -> VpnCapabilities;

    /// Whether the app may start the tunnel now, without asking. Never
    /// shows UI.
    async fn consent(&self) -> Result<Consent, VpnError>;

    /// Ask for consent and install or update the system VPN profile.
    ///
    /// * Android → `VpnService.prepare`; the system dialog runs through
    ///   the host activity. `profile` is unused.
    /// * iOS → loads the app's `NETunnelProviderManager` for
    ///   `profile.provider_bundle_id` (or creates it), applies `profile`
    ///   and saves it, which shows the system prompt the first time.
    async fn prepare(&self, profile: VpnProfile, cancel: CancelToken) -> Result<Consent, VpnError>;

    /// Start the tunnel. `options` reach [`TunnelHandler::start`] in the
    /// tunnel process unchanged. Returns once the OS accepted the
    /// request; progress arrives on [`Vpn::states`].
    async fn start(&self, options: Vec<u8>) -> Result<(), VpnError>;

    /// Stop the tunnel. [`TunnelHandler::stop`] gets
    /// [`StopReason::Requested`].
    async fn stop(&self) -> Result<(), VpnError>;

    /// The tunnel's current state.
    async fn state(&self) -> Result<VpnState, VpnError>;

    /// Every state change, starting with the current state.
    #[stream]
    fn states(&self) -> VpnState;

    /// iOS on-demand rules (`NEOnDemandRule`). Android has no app-set
    /// equivalent: always-on is a system setting ([`Vpn::open_settings`]),
    /// so this answers [`VpnError::Unsupported`] there.
    async fn set_on_demand(&self, on_demand: OnDemand) -> Result<(), VpnError>;

    /// Remove the VPN profile (iOS `removeFromPreferences`). Android keeps
    /// no profile; succeeds without doing anything.
    async fn remove_profile(&self) -> Result<(), VpnError>;

    /// Open the system VPN settings, where Android users turn on
    /// always-on and lockdown. iOS cannot open them: answers
    /// [`VpnError::Unsupported`].
    async fn open_settings(&self) -> Result<(), VpnError>;

    /// Android 10+ always-on and lockdown state, read from the running
    /// tunnel ([`VpnError::NotRunning`] otherwise). iOS has no such state
    /// ([`VpnError::Unsupported`]; on-demand rules play that role).
    async fn always_on(&self) -> Result<AlwaysOn, VpnError>;

    /// Send `message` to the running tunnel's
    /// [`TunnelHandler::app_message`] and return its answer (iOS
    /// `sendProviderMessage` → `handleAppMessage`; Android calls the
    /// handler in-process). [`VpnError::NotRunning`] when no tunnel runs.
    async fn send_message(&self, message: Vec<u8>) -> Result<Vec<u8>, VpnError>;

    /// Messages the tunnel sends with [`Tunnel::send_to_app`], while it
    /// runs. iOS has no push from a provider to its app: the backend keeps
    /// one provider message pending that the tunnel answers when it has
    /// something to say.
    #[stream]
    fn tunnel_messages(&self) -> Vec<u8>;
}

/// The running tunnel, hosted natively in the tunnel process: the
/// Android `VpnService`, the iOS `NEPacketTunnelProvider`.
#[plugin(name = "istmo.vpn.tunnel", crate = "::istmo_core")]
pub trait Tunnel {
    /// Apply `config` to the tunnel interface.
    ///
    /// * Android → `VpnService.Builder` … `establish()`. The descriptor is
    ///   detached from its `ParcelFileDescriptor` and returned in
    ///   [`Established::fd`]; the caller owns it. Calling again builds a
    ///   new interface and a new descriptor; close the old one after
    ///   switching.
    /// * iOS → `setTunnelNetworkSettings`. [`Established::fd`] is `None`:
    ///   the interface stays the provider's `utun`, which
    ///   `TunnelClient::open` finds.
    ///
    /// Prefer `TunnelClient::open`, which validates `config` and wraps
    /// the descriptor.
    async fn establish(&self, config: TunnelConfig) -> Result<Established, TunnelError>;

    /// Keep socket `fd` out of the tunnel (Android
    /// `VpnService.protect`). Succeeds without doing anything on iOS,
    /// where the provider's own sockets bypass the tunnel.
    async fn protect(&self, fd: i32) -> Result<(), TunnelError>;

    /// iOS `reasserting`: the system shows the VPN as reconnecting while
    /// `true`. No-op on Android.
    async fn set_reasserting(&self, reasserting: bool) -> Result<(), TunnelError>;

    /// End the tunnel from inside: Android stops the service, iOS calls
    /// `cancelTunnelWithError`. [`TunnelHandler::stop`] still runs, with
    /// [`StopReason::Requested`] or [`StopReason::Failed`].
    async fn stop(&self, error: Option<TunnelError>) -> Result<(), TunnelError>;

    /// The physical network under the tunnel, starting with the current
    /// one. Android watches non-VPN networks (the app's own default
    /// network is the VPN once it runs); iOS watches the provider's path.
    #[stream]
    fn underlay(&self) -> UnderlayPath;

    /// Bind socket `fd` to the current underlay network, so it keeps using
    /// that interface (Android 6+ `Network.bindSocket`; iOS
    /// `IP_BOUND_IF` / `IPV6_BOUND_IF` to the path's interface).
    /// [`TunnelError::Failed`] while offline.
    async fn bind_to_underlay(&self, fd: i32) -> Result<(), TunnelError>;

    /// The [`VpnProfile::provider_configuration`] bytes the app saved with
    /// [`Vpn::prepare`]; empty when it saved none.
    async fn provider_configuration(&self) -> Result<Vec<u8>, TunnelError>;

    /// Android 10+ always-on and lockdown state of this service
    /// ([`TunnelError::Unsupported`] before Android 10 and on iOS).
    async fn always_on(&self) -> Result<AlwaysOn, TunnelError>;

    /// Hand the app a message; it arrives on [`Vpn::tunnel_messages`].
    /// Undelivered messages beyond a small queue are dropped, oldest
    /// first.
    async fn send_to_app(&self, message: Vec<u8>) -> Result<(), TunnelError>;

    /// iOS: pump the provider's `packetFlow` through socket `fd` (one end
    /// of a datagram socket pair; the native side owns it from then on and
    /// closes it when the pump stops). Every datagram is one bare IP
    /// packet. Used by `TunnelClient::open` when the provider's `utun`
    /// descriptor cannot be found. Android always has a descriptor:
    /// [`TunnelError::Unsupported`].
    async fn attach_packet_flow(&self, fd: i32) -> Result<(), TunnelError>;
}

/// The tunnel's owner, implemented by the app in Rust and called by the
/// native side of the tunnel process.
///
/// Register it next to [`TunnelClient`]:
///
/// ```ignore
/// istmo::runtime!(
///     plugins: [istmo_vpn::TunnelClient],
///     hosts: [istmo_vpn::TunnelHandler => MyTunnel::default()],
/// );
/// ```
///
/// The native side encodes these calls by hand (no generated client), so
/// argument types and order are part of the wire contract pinned by
/// `tests/tunnel_flow.rs`.
#[plugin(name = "istmo.vpn.handler", crate = "::istmo_core")]
pub trait TunnelHandler {
    /// The OS starts the tunnel. Bring it up with `TunnelClient::open`
    /// before returning: iOS reports the tunnel connected (or failed with
    /// the returned error) when this returns; Android stops the service
    /// on an error.
    ///
    /// `options` are the bytes given to [`Vpn::start`]; empty for
    /// [`StartTrigger::AlwaysOn`] and [`StartTrigger::OnDemand`].
    async fn start(&self, trigger: StartTrigger, options: Vec<u8>) -> Result<(), TunnelError>;

    /// The tunnel is going down. Stop using the `TunDevice`; the OS tears
    /// the interface down after this returns.
    async fn stop(&self, reason: StopReason);

    /// iOS sleep / wake. Sleep waits for this to return.
    async fn lifecycle(&self, event: LifecycleEvent);

    /// A message from the app ([`Vpn::send_message`]); the returned bytes
    /// are its answer.
    async fn app_message(&self, message: Vec<u8>) -> Result<Vec<u8>, TunnelError>;
}
