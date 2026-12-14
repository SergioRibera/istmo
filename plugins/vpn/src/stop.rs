//! Why a provider stops, shared by every provider kind.
//!
//! The native side writes it by hand: a unit-only enum, encoded as the
//! variant index. New variants go at the end; `tests/tunnel_flow.rs`
//! pins the indices.

use istmo_macros::message;

/// Why an OS-run provider (the packet tunnel, an app or DNS proxy) is
/// going down.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StopReason {
    /// The app stopped it (`Vpn::stop`, `Tunnel::stop` without an
    /// error), or the person turned it off.
    Requested,
    /// It was taken away: Android `onRevoke` (another VPN app, consent
    /// withdrawn), iOS configuration disabled or removed.
    Revoked,
    /// iOS: another configuration became active.
    Superseded,
    /// The app stopped it with an error (`Tunnel::stop`,
    /// `ProxyProvider::stop`), or the provider failed.
    Failed,
    /// The OS stopped it for its own reasons (process teardown, user
    /// switch, sleep without on-demand, …).
    System,
}
