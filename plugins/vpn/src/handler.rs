//! Argument types of [`TunnelHandler`](crate::TunnelHandler).
//!
//! The native side writes them by hand (Kotlin `IstmoTunnelHandler`,
//! Swift `IstmoTunnelHandler`): each is a unit-only enum, so its encoding
//! is the variant index as a varint. New variants go at the end;
//! `tests/handler_wire.rs` pins the indices.

use istmo_macros::message;

/// Who started the tunnel.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StartTrigger {
    /// [`Vpn::start`](crate::Vpn::start) in the app.
    App,
    /// Android always-on: the system started the service at boot, after
    /// an update or a crash, without the app.
    AlwaysOn,
    /// iOS on-demand rules, or the person turned the VPN on in Settings.
    OnDemand,
}

/// Why the tunnel is going down.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StopReason {
    /// [`Vpn::stop`](crate::Vpn::stop), [`Tunnel::stop`](crate::Tunnel::stop)
    /// without an error, or the person turned the VPN off.
    Requested,
    /// The VPN was taken away: Android `onRevoke` (another VPN app,
    /// consent withdrawn), iOS profile disabled or removed.
    Revoked,
    /// iOS: another VPN configuration became active.
    Superseded,
    /// [`Tunnel::stop`](crate::Tunnel::stop) with an error, or the
    /// provider failed.
    Failed,
    /// The OS stopped it for its own reasons (process teardown, user
    /// switch, sleep without on-demand, …).
    System,
}
