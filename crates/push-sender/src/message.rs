//! What to send, independent of the provider.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::MessageError;
use crate::payload;

/// Delivery priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Priority {
    /// Delivered when convenient for the device's battery (APNs 5, FCM
    /// `NORMAL`, Web Push `Urgency: normal`).
    Normal,
    /// Delivered at once, waking the device (APNs 10, FCM `HIGH`, Web
    /// Push `Urgency: high`). Needed for Android data messages to run
    /// while the app is in the background.
    High,
}

/// What the device shows on the lock screen. It controls display only:
/// APNs and FCM still carry the text, so content the provider must not
/// read goes in the app (send a neutral alert and fetch the rest).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Visibility {
    /// Everything.
    Public,
    /// That there is a notification, not its content (Android public
    /// version, Apple hidden previews with an empty placeholder).
    #[default]
    Private,
    /// Nothing on a locked screen (Android `VISIBILITY_SECRET`; Apple
    /// shows the private form, the closest it has).
    Secret,
}

impl Visibility {
    /// Wire value of [`payload::VISIBILITY`].
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
            Self::Secret => "secret",
        }
    }
}

/// A visible notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub(crate) title: String,
    pub(crate) subtitle: Option<String>,
    pub(crate) body: Option<String>,
    pub(crate) channel: Option<String>,
    pub(crate) group: Option<String>,
    pub(crate) url: Option<String>,
    pub(crate) visibility: Visibility,
    pub(crate) lock_title: Option<String>,
    pub(crate) sound: bool,
    pub(crate) badge: Option<u32>,
}

impl Alert {
    /// An alert with a title, [`Visibility::Private`] and sound.
    #[must_use]
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            subtitle: None,
            body: None,
            channel: None,
            group: None,
            url: None,
            visibility: Visibility::default(),
            lock_title: None,
            sound: true,
            badge: None,
        }
    }

    /// Second line (Apple subtitle; appended to the body elsewhere).
    #[must_use]
    pub fn with_subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    /// Main text.
    #[must_use]
    pub fn with_body(mut self, body: impl Into<String>) -> Self {
        self.body = Some(body.into());
        self
    }

    /// Channel id the app declared with `istmo-notifications`
    /// (Android, web); unknown ids fall back to `default` on the device.
    #[must_use]
    pub fn with_channel(mut self, channel: impl Into<String>) -> Self {
        self.channel = Some(channel.into());
        self
    }

    /// Group id (Android group, Apple `thread-id`).
    #[must_use]
    pub fn with_group(mut self, group: impl Into<String>) -> Self {
        self.group = Some(group.into());
        self
    }

    /// Opened as a deep link when the user taps it.
    #[must_use]
    pub fn with_url(mut self, url: impl Into<String>) -> Self {
        self.url = Some(url.into());
        self
    }

    /// Lock-screen visibility.
    #[must_use]
    pub const fn with_visibility(mut self, visibility: Visibility) -> Self {
        self.visibility = visibility;
        self
    }

    /// Title a locked screen shows for [`Visibility::Private`] (Android
    /// public version); the platform's "content hidden" text otherwise.
    #[must_use]
    pub fn with_lock_title(mut self, title: impl Into<String>) -> Self {
        self.lock_title = Some(title.into());
        self
    }

    /// No sound (the channel's sound still applies on Android 8+).
    #[must_use]
    pub const fn silent(mut self) -> Self {
        self.sound = false;
        self
    }

    /// Apple app badge number (`0` clears it).
    #[must_use]
    pub const fn with_badge(mut self, badge: u32) -> Self {
        self.badge = Some(badge);
        self
    }
}

/// One push message.
///
/// With an [`Alert`] the device shows a notification even when the app
/// is closed; without one it is a data message the app receives on its
/// `messages` stream (Android, web: also while closed, kept for the
/// next launch; Apple: a background push, which wakes the app and which
/// the system throttles to a few per hour).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Message {
    pub(crate) id: Option<String>,
    pub(crate) alert: Option<Alert>,
    pub(crate) user_data: Option<String>,
    pub(crate) data: BTreeMap<String, String>,
    pub(crate) priority: Option<Priority>,
    pub(crate) ttl: Option<Duration>,
    pub(crate) collapse_key: Option<String>,
}

/// Longest notification id (the device's `NotificationId`).
pub const MAX_ID_LEN: usize = 64;
/// Largest user data, in bytes (the device's limit).
pub const MAX_USER_DATA_LEN: usize = 3 * 1024;
/// Longest APNs collapse id, in bytes.
pub const MAX_COLLAPSE_LEN: usize = 64;

impl Message {
    /// A message showing `alert`.
    #[must_use]
    pub fn alert(alert: Alert) -> Self {
        Self {
            alert: Some(alert),
            ..Self::default()
        }
    }

    /// A data message (no alert); add entries with [`Self::with_data`].
    #[must_use]
    pub fn data() -> Self {
        Self::default()
    }

    /// Notification id on the device: a later message with the same id
    /// replaces it. Generated when an alert has none.
    #[must_use]
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Handed back in the tap response (`NotificationResponse::user_data`).
    #[must_use]
    pub fn with_user_data(mut self, data: impl Into<String>) -> Self {
        self.user_data = Some(data.into());
        self
    }

    /// One app data entry. Keys starting with `istmo.` are reserved.
    #[must_use]
    pub fn with_data(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.data.insert(key.into(), value.into());
        self
    }

    /// Delivery priority; default [`Priority::High`] with an alert,
    /// [`Priority::Normal`] without.
    #[must_use]
    pub const fn with_priority(mut self, priority: Priority) -> Self {
        self.priority = Some(priority);
        self
    }

    /// How long the provider keeps it for an offline device; zero =
    /// deliver now or drop. Default: the provider's (APNs up to 30
    /// days, FCM and Web Push 4 weeks).
    #[must_use]
    pub const fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = Some(ttl);
        self
    }

    /// Messages with the same key replace each other while waiting for
    /// an offline device (APNs `apns-collapse-id`, FCM `collapse_key`,
    /// Web Push `Topic`).
    #[must_use]
    pub fn with_collapse_key(mut self, key: impl Into<String>) -> Self {
        self.collapse_key = Some(key.into());
        self
    }

    /// The alert, if any.
    #[must_use]
    pub const fn alert_ref(&self) -> Option<&Alert> {
        self.alert.as_ref()
    }

    pub(crate) fn effective_priority(&self) -> Priority {
        self.priority.unwrap_or_else(|| {
            if self.alert.is_some() {
                Priority::High
            } else {
                Priority::Normal
            }
        })
    }

    /// Checks ids, keys and lengths (payload sizes are checked per
    /// provider when the payload is built).
    pub fn validate(&self) -> Result<(), MessageError> {
        if let Some(id) = &self.id
            && !valid_id(id)
        {
            return Err(MessageError::Field("id"));
        }
        if self
            .user_data
            .as_ref()
            .is_some_and(|d| d.len() > MAX_USER_DATA_LEN)
        {
            return Err(MessageError::Field("user_data"));
        }
        if let Some(key) = &self.collapse_key
            && (key.is_empty() || key.len() > MAX_COLLAPSE_LEN)
        {
            return Err(MessageError::Field("collapse_key"));
        }
        if let Some(alert) = &self.alert
            && alert.title.trim().is_empty()
        {
            return Err(MessageError::Field("title"));
        }
        if let Some(key) = self.data.keys().find(|k| payload::is_reserved_key(k)) {
            return Err(MessageError::ReservedKey(key.clone()));
        }
        if self.data.keys().any(String::is_empty) {
            return Err(MessageError::Field("data key"));
        }
        if self.alert.is_none() && self.data.is_empty() && self.user_data.is_none() {
            return Err(MessageError::Field("data"));
        }
        Ok(())
    }
}

/// The device's `NotificationId` rule: 1..=64 bytes of
/// `[A-Za-z0-9._:-]`.
pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_rejects_reserved_keys_and_bad_ids() {
        assert_eq!(
            Message::data().with_data("istmo.id", "x").validate(),
            Err(MessageError::ReservedKey("istmo.id".into()))
        );
        assert_eq!(
            Message::data().with_data("google.x", "x").validate(),
            Err(MessageError::ReservedKey("google.x".into()))
        );
        assert_eq!(
            Message::alert(Alert::new("t")).with_id("bad id").validate(),
            Err(MessageError::Field("id"))
        );
        assert_eq!(Message::data().validate(), Err(MessageError::Field("data")));
        assert!(
            Message::alert(Alert::new("t"))
                .with_id("a:b-c.d_e")
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn priority_defaults_follow_the_alert() {
        assert_eq!(
            Message::alert(Alert::new("t")).effective_priority(),
            Priority::High
        );
        assert_eq!(
            Message::data().with_data("k", "v").effective_priority(),
            Priority::Normal
        );
    }
}
