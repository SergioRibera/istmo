//! The push payload convention, version 1 (shared with
//! `istmo-push-sender::payload`; the Kotlin, Swift and service worker
//! ports read the same names).
//!
//! A message is a flat string map: FCM `data`, the decrypted JSON
//! object of a Web Push / UnifiedPush body, the custom keys next to
//! `aps` in an APNs payload. Keys starting with [`PREFIX`] belong to the
//! convention; the rest is app data.

/// Convention version.
pub const VERSION: &str = "istmo.v";
/// Notification id (same key the Apple backend writes for local ones).
pub const ID: &str = "istmo.id";
/// Title: present = the plugin shows a notification.
pub const TITLE: &str = "istmo.title";
/// Subtitle.
pub const SUBTITLE: &str = "istmo.subtitle";
/// Body.
pub const BODY: &str = "istmo.body";
/// Channel id.
pub const CHANNEL: &str = "istmo.channel";
/// Group id.
pub const GROUP: &str = "istmo.group";
/// Deep link opened on tap.
pub const URL: &str = "istmo.url";
/// User data handed back in the tap response.
pub const USER_DATA: &str = "istmo.ud";
/// Lock-screen visibility: `public`, `private`, `secret`.
pub const VISIBILITY: &str = "istmo.vis";
/// `"1"`: no sound.
pub const SILENT: &str = "istmo.silent";
/// Prefix of every convention key.
pub const PREFIX: &str = "istmo.";

/// Apple categories registered per visibility (the server sets
/// `aps.category` to one of them).
pub const APPLE_CATEGORY_PUBLIC: &str = "istmo.push.public";
/// See [`APPLE_CATEGORY_PUBLIC`].
pub const APPLE_CATEGORY_PRIVATE: &str = "istmo.push.private";
/// See [`APPLE_CATEGORY_PUBLIC`].
pub const APPLE_CATEGORY_SECRET: &str = "istmo.push.secret";
