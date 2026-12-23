//! Remote push notifications (feature `push`): register with the
//! platform's push service, hand the token to the app server, receive
//! messages, also while the app is closed.
//!
//! One contract, [`PushNotifications`] (`istmo.notifications.push`),
//! next to [`crate::Notifications`]:
//!
//! | Target | Provider | Cargo feature |
//! |---|---|---|
//! | iOS, iPadOS | APNs (`registerForRemoteNotifications`) | `push` |
//! | Android | FCM (`firebase-messaging` only, no other Firebase product) | `push-fcm` |
//! | Android | UnifiedPush (a distributor app, no Google services) | `push-unifiedpush` |
//! | Web | Web Push (`PushManager`, VAPID) through the plugin's service worker | `push` |
//! | Desktop | none: [`PushUnavailable::Desktop`] | `push` |
//!
//! * Permission: ask with [`crate::NotificationsClient::request_permission`]
//!   (the same prompt); registering does not prompt.
//! * [`PushNotifications::register`] returns a [`PushRegistration`]: the
//!   provider, the token or endpoint and what the server needs with it
//!   (APNs environment, Web Push keys). Send it to the app server, which
//!   sends with `istmo-push-sender`.
//! * Tokens rotate: [`PushNotifications::registrations`] reports every
//!   change, and [`PushNotifications::registration`] returns the current
//!   one (also a change made while the app was closed).
//! * A message with a title is shown by the plugin through the app's
//!   channels (Android, web: the payload carries a channel and a
//!   lock-screen visibility; Apple: the system shows it with a category
//!   the plugin registers per visibility). Taps arrive on
//!   [`crate::NotificationResponses`] like any notification's.
//! * Every message reaches [`PushNotifications::messages`] while the app
//!   runs; data messages received while it was closed are kept (the
//!   last 32) and replayed to the first subscriber.
//!
//! The payload convention (`istmo.*` keys) is in [`keys`]; the server
//! crate writes the same names.

#![allow(
    clippy::doc_markdown,
    reason = "product names (UnifiedPush, TestFlight) are prose, not code"
)]

use istmo_core::HostCtx;
use istmo_macros::{plugin, stream};

pub mod keys;
mod payload;
mod types;
mod unavailable;
#[cfg(target_arch = "wasm32")]
mod web;

pub use payload::PushPayload;
pub use types::*;
pub use unavailable::UnavailablePush;

/// Wire identifier of the push contract.
pub const PUSH_PLUGIN_ID: &str = "istmo.notifications.push";

/// Data messages received while nobody listened, replayed to the first
/// subscriber of [`PushNotifications::messages`].
pub const PUSH_BACKLOG: usize = 32;

/// The push contract.
///
/// `remote = false`: tokens belong to the app process (the messaging
/// service and the APNs callbacks run there).
#[plugin(
    name = "istmo.notifications.push",
    crate = "::istmo_core",
    remote = false
)]
pub trait PushNotifications {
    /// Which providers this build and device can use.
    #[istmo_macros::blocking]
    async fn capabilities(&self, ctx: HostCtx) -> PushCapabilities;

    /// Registers with the first provider of `request` that works and
    /// returns its token. Registering again returns the current token
    /// (or a fresh one when the provider rotated it).
    #[istmo_macros::blocking]
    async fn register(
        &self,
        ctx: HostCtx,
        request: PushRequest,
    ) -> Result<PushRegistration, PushError>;

    /// The current registration, `None` before the first one or after
    /// [`Self::unregister`]. Includes a rotation that happened while the
    /// app was closed: compare it with what the server has.
    #[istmo_macros::blocking]
    async fn registration(&self, ctx: HostCtx) -> Result<Option<PushRegistration>, PushError>;

    /// Deletes the token at the provider; no more messages arrive.
    #[istmo_macros::blocking]
    async fn unregister(&self, ctx: HostCtx) -> Result<(), PushError>;

    /// Token changes, removals and failures, as they happen. Events
    /// emitted while nobody listens are kept (the last 16).
    #[stream]
    fn registrations(&self) -> PushRegistrationEvent;

    /// Received messages (shown or data only). See [`PUSH_BACKLOG`].
    #[stream]
    fn messages(&self) -> PushMessage;
}
