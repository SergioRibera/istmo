//! Reads the push payload convention ([`super::keys`]) into a
//! [`PushMessage`], and turns its alert into a [`Notification`].
//!
//! The Kotlin (`PushPayload.kt`), Swift (`PushPayload.swift`) and
//! service worker ports follow this file; `tests/push_payload.rs` feeds
//! it what `istmo-push-sender` writes.

use super::keys;
use super::{PushAlert, PushEntry, PushMessage, PushProvider, PushVisibility};
use crate::{ChannelId, Group, GroupId, LockScreen, Notification, NotificationId};

/// A parsed payload.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PushPayload {
    /// `istmo.id`, when it is a valid notification id.
    pub notification_id: Option<String>,
    /// The alert, when the payload has a title.
    pub alert: Option<PushAlert>,
    /// `istmo.ud`.
    pub user_data: Option<String>,
    /// Every key outside the convention, sorted by key.
    pub data: Vec<PushEntry>,
}

impl PushPayload {
    /// Reads a flat string map. Unknown `istmo.*` keys are dropped
    /// (a newer sender); a blank title means no alert.
    pub fn parse<K, V>(entries: impl IntoIterator<Item = (K, V)>) -> Self
    where
        K: AsRef<str>,
        V: Into<String>,
    {
        let mut out = Self::default();
        let mut fields: std::collections::BTreeMap<&'static str, String> =
            std::collections::BTreeMap::new();
        let known = [
            keys::ID,
            keys::TITLE,
            keys::SUBTITLE,
            keys::BODY,
            keys::CHANNEL,
            keys::GROUP,
            keys::URL,
            keys::USER_DATA,
            keys::VISIBILITY,
            keys::SILENT,
        ];
        for (key, value) in entries {
            let key = key.as_ref();
            if let Some(name) = known.iter().find(|k| **k == key) {
                fields.insert(name, value.into());
            } else if !key.starts_with(keys::PREFIX) {
                out.data.push(PushEntry {
                    key: key.to_owned(),
                    value: value.into(),
                });
            }
        }
        out.data.sort_by(|a, b| a.key.cmp(&b.key));
        let mut take = |key| fields.remove(key).filter(|v: &String| !v.is_empty());
        out.notification_id =
            take(keys::ID).filter(|id| NotificationId::try_from(id.as_str()).is_ok());
        out.user_data = take(keys::USER_DATA);
        let title = take(keys::TITLE).filter(|t| !t.trim().is_empty());
        let subtitle = take(keys::SUBTITLE);
        let body = take(keys::BODY);
        let channel = take(keys::CHANNEL);
        let group = take(keys::GROUP);
        let url = take(keys::URL);
        let visibility = match take(keys::VISIBILITY).as_deref() {
            Some("public") => PushVisibility::Public,
            Some("secret") => PushVisibility::Secret,
            _ => PushVisibility::Private,
        };
        let silent = take(keys::SILENT).as_deref() == Some("1");
        out.alert = title.map(|title| PushAlert {
            title,
            subtitle,
            body,
            channel,
            group,
            url,
            visibility,
            silent,
        });
        out
    }

    /// The message the app's stream receives.
    #[must_use]
    pub fn into_message(
        self,
        provider: PushProvider,
        shown: bool,
        while_closed: bool,
        received_ms: i64,
    ) -> PushMessage {
        PushMessage {
            provider,
            notification_id: self.notification_id,
            alert: self.alert,
            shown,
            user_data: self.user_data,
            data: self.data,
            while_closed,
            received_ms,
        }
    }

    /// The notification the plugin shows for the alert: the given id (or
    /// a fallback derived from `fallback_id`), the channel (unknown ones
    /// fall back to `default` on the device), the lock-screen visibility.
    #[must_use]
    pub fn notification(&self, fallback_id: &str) -> Option<Notification> {
        let alert = self.alert.as_ref()?;
        let id = self
            .notification_id
            .as_deref()
            .filter(|id| NotificationId::try_from(*id).is_ok())
            .unwrap_or(fallback_id);
        let mut n = Notification::new(id, alert.title.clone()).ok()?;
        n.subtitle.clone_from(&alert.subtitle);
        n.body.clone_from(&alert.body);
        n.channel = alert
            .channel
            .as_deref()
            .and_then(|c| ChannelId::try_from(c).ok());
        n.group = alert
            .group
            .as_deref()
            .and_then(|g| GroupId::try_from(g).ok())
            .map(|id| Group {
                id,
                title: None,
                summary: None,
            });
        n.url.clone_from(&alert.url);
        n.user_data.clone_from(&self.user_data);
        n.lock_screen = Some(match alert.visibility {
            PushVisibility::Public => LockScreen::Public,
            PushVisibility::Private => LockScreen::HideContent,
            PushVisibility::Secret => LockScreen::Hidden,
        });
        if alert.silent {
            n.sound = Some(crate::Sound::Silent);
        }
        Some(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_alert_and_app_data() {
        let payload = PushPayload::parse([
            ("istmo.v", "1"),
            ("istmo.id", "msg-1"),
            ("istmo.title", "Coach"),
            ("istmo.body", "Moved"),
            ("istmo.channel", "messages"),
            ("istmo.vis", "secret"),
            ("istmo.ud", "{}"),
            ("istmo.future", "x"),
            ("thread", "7"),
        ]);
        assert_eq!(payload.notification_id.as_deref(), Some("msg-1"));
        let alert = payload.alert.clone().unwrap();
        assert_eq!(alert.title, "Coach");
        assert_eq!(alert.visibility, PushVisibility::Secret);
        assert_eq!(
            payload.data,
            vec![PushEntry {
                key: "thread".into(),
                value: "7".into()
            }]
        );
        let n = payload.notification("fallback").unwrap();
        assert_eq!(n.id.as_str(), "msg-1");
        assert_eq!(n.channel.unwrap().as_str(), "messages");
        assert_eq!(n.lock_screen, Some(LockScreen::Hidden));
        assert_eq!(n.user_data.as_deref(), Some("{}"));
    }

    #[test]
    fn data_only_and_bad_ids() {
        let payload = PushPayload::parse([("istmo.id", "bad id"), ("sync", "1")]);
        assert!(payload.alert.is_none());
        assert!(payload.notification_id.is_none());
        assert!(payload.notification("f").is_none());
    }
}
