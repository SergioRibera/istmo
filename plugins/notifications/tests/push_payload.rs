//! The payload `istmo-push-sender` writes is the payload this crate
//! reads: every convention key round-trips into the message the app
//! receives and the notification the plugin shows.

#![cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]

use istmo_notifications::LockScreen;
use istmo_notifications::push::{PushPayload, PushProvider, PushVisibility};
use istmo_push_sender::payload::data_map;
use istmo_push_sender::{Alert, Message, Visibility};

#[test]
fn alert_message_round_trips() {
    let message = Message::alert(
        Alert::new("Coach")
            .with_subtitle("Session")
            .with_body("Moved to 18:00")
            .with_channel("messages")
            .with_group("coach-1")
            .with_url("myos://sessions/9")
            .with_visibility(Visibility::Secret)
            .silent(),
    )
    .with_id("msg-1")
    .with_user_data("{\"session\":9}")
    .with_data("kind", "reschedule");
    let map = data_map(&message, Some("msg-1"));
    let payload = PushPayload::parse(map.iter().map(|(k, v)| (k.as_str(), v.clone())));

    let alert = payload.alert.clone().expect("alert");
    assert_eq!(alert.title, "Coach");
    assert_eq!(alert.subtitle.as_deref(), Some("Session"));
    assert_eq!(alert.body.as_deref(), Some("Moved to 18:00"));
    assert_eq!(alert.channel.as_deref(), Some("messages"));
    assert_eq!(alert.group.as_deref(), Some("coach-1"));
    assert_eq!(alert.url.as_deref(), Some("myos://sessions/9"));
    assert_eq!(alert.visibility, PushVisibility::Secret);
    assert!(alert.silent);

    let n = payload.notification("fallback").expect("notification");
    assert_eq!(n.id.as_str(), "msg-1");
    assert_eq!(n.lock_screen, Some(LockScreen::Hidden));
    assert_eq!(n.user_data.as_deref(), Some("{\"session\":9}"));

    let received = payload.into_message(PushProvider::Fcm, true, false, 7);
    assert_eq!(received.get("kind"), Some("reschedule"));
    assert_eq!(received.data.len(), 1, "convention keys are not app data");
}

#[test]
fn data_message_and_web_push_json_round_trip() {
    let message = Message::data().with_data("sync", "workouts").with_id("s-1");
    let map = data_map(&message, Some("s-1"));
    let json = istmo_push_sender::payload::json_object(&map);
    // The service worker and the UnifiedPush service parse this object.
    let text = String::from_utf8(json).unwrap();
    assert!(text.contains("\"istmo.v\":\"1\""));
    let payload = PushPayload::parse(map.iter().map(|(k, v)| (k.as_str(), v.clone())));
    assert!(payload.alert.is_none());
    assert_eq!(payload.notification_id.as_deref(), Some("s-1"));
    assert_eq!(payload.data.len(), 1);
}

#[test]
fn visibility_defaults_to_private() {
    let message = Message::alert(Alert::new("Hi"));
    let map = data_map(&message, Some("a"));
    let payload = PushPayload::parse(map.iter().map(|(k, v)| (k.as_str(), v.clone())));
    assert_eq!(payload.alert.unwrap().visibility, PushVisibility::Private);
}
