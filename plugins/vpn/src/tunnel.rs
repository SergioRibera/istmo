//! The packet tunnel contracts: [`Vpn`] (app process), [`Tunnel`] and
//! [`TunnelHandler`] (tunnel process).

use crate::{
    AlwaysOn, BatteryOptimization, Consent, DeviceSecurity, Established, ForegroundNotification,
    LifecycleEvent, OnDemand, ProcessExit, StartTrigger, StopReason, TunnelConfig, TunnelError,
    UnderlayPath, VpnCapabilities, VpnError, VpnProfile, VpnState,
};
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

    /// Set (`Some`) or remove (`None`) the ongoing notification of the
    /// Android tunnel service; see [`ForegroundNotification`]. Kept for
    /// later starts; applied at once while the tunnel runs (posted,
    /// updated, or removed with the service leaving the foreground). iOS
    /// accepts it and does nothing: the system shows the VPN itself.
    async fn set_notification(
        &self,
        notification: Option<ForegroundNotification>,
    ) -> Result<(), VpnError>;

    /// The app's battery optimization (Android 6+
    /// `PowerManager.isIgnoringBatteryOptimizations`, Android 9+
    /// `ActivityManager.isBackgroundRestricted`).
    /// [`BatteryOptimization::NotApplicable`] on iOS. Never shows UI.
    async fn battery_optimization(&self) -> Result<BatteryOptimization, VpnError>;

    /// Ask the person to exempt the app from battery optimization (the
    /// system dialog `ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS`, through
    /// the host activity; [`VpnError::NoActivity`] without one) and answer
    /// the state once it closes. Where a vendor removed the dialog, opens
    /// the system's battery optimization list instead and answers the
    /// state at once. A [`BatteryOptimization::Restricted`] app is sent to
    /// its own settings page, the only place that lifts it. Answers
    /// without asking when there is nothing to ask (already unrestricted,
    /// iOS).
    ///
    /// The `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS` permission comes with
    /// the `tunnel` feature: Google Play allows it for VPN apps, whose
    /// core function stops when the OS defers them.
    async fn request_battery_exemption(
        &self,
        cancel: CancelToken,
    ) -> Result<BatteryOptimization, VpnError>;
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

    /// [`Vpn::set_notification`] from the tunnel, which knows its state
    /// first (it runs in the app process on Android, where it also works
    /// while no activity exists). iOS accepts it and does nothing.
    async fn set_notification(
        &self,
        notification: Option<ForegroundNotification>,
    ) -> Result<(), TunnelError>;

    /// The device's screen lock, storage encryption and OS version as the
    /// tunnel process can read them (see [`DeviceSecurity`] for the source
    /// of each field). Never shows UI; works while the tunnel runs without
    /// an activity (Android) and inside the packet tunnel extension (iOS).
    async fn device_security(&self) -> Result<DeviceSecurity, TunnelError>;

    /// How the app's earlier processes ended, newest first (at most
    /// 16), as the OS recorded them: crashes, ANRs, low-memory kills, the
    /// person stopping the app. Android 11+ (`getHistoricalProcessExitReasons`);
    /// earlier Android versions and iOS answer an empty list. Never shows
    /// UI; for diagnostics reports.
    async fn process_exits(&self) -> Result<Vec<ProcessExit>, TunnelError>;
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
