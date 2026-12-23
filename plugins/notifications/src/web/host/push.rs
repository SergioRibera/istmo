//! Web Push for [`WebNotifications`] (feature `push`): `PushManager`
//! subscriptions with the app server's VAPID key, messages from the
//! service worker's queue.
//!
//! The worker (`web/istmo-notifications-sw.js`) shows a message that
//! carries a title (with the plugin's `data`, so a tap comes back as a
//! response) and queues every message as a `push` entry; the page drains
//! the queue into [`PushNotifications::messages`]. A
//! `pushsubscriptionchange` is queued too, and the page re-reads the
//! subscription and reports it.

#![allow(
    clippy::future_not_send,
    reason = "wasm32-unknown-unknown is single-threaded: these futures run on the JS event loop, behind `js::local` where a `Send` one is needed"
)]

use std::collections::VecDeque;
use std::sync::Mutex;

use istmo_core::HostCtx;
use istmo_core::sync::lock;
use js_sys::{Object, Uint8Array};
use wasm_bindgen::JsValue;

use super::{Inner, WebNotifications, js, now};
use crate::push::{
    PUSH_BACKLOG, PushAvailability, PushCapabilities, PushError, PushKeys, PushMessage,
    PushNotifications, PushPayload, PushProvider, PushProviderStatus, PushRegistration,
    PushRegistrationEvent, PushRequest, PushUnavailable,
};
use crate::{Notification, NotificationId, PlatformError};

/// Registration events kept before the first subscriber.
const EVENT_BACKLOG: usize = 16;
/// Depth of each subscriber's channel.
const SUBSCRIBER_DEPTH: usize = 256;

/// Subscribers and backlogs of the two streams.
#[derive(Debug)]
pub(crate) struct PushHub {
    state: Mutex<HubState>,
    /// When this page started, Unix-epoch milliseconds: queued messages
    /// older than it arrived while no page ran.
    started_ms: i64,
}

#[derive(Debug, Default)]
struct HubState {
    events: Vec<flume::Sender<PushRegistrationEvent>>,
    event_backlog: VecDeque<PushRegistrationEvent>,
    messages: Vec<flume::Sender<PushMessage>>,
    message_backlog: VecDeque<PushMessage>,
    last: Option<PushRegistration>,
}

impl PushHub {
    pub(crate) fn new(started_ms: i64) -> Self {
        Self {
            state: Mutex::new(HubState::default()),
            started_ms,
        }
    }

    fn message(&self, message: PushMessage) {
        let mut state = lock(&self.state);
        if state.messages.is_empty() {
            if state.message_backlog.len() == PUSH_BACKLOG {
                state.message_backlog.pop_front();
            }
            state.message_backlog.push_back(message);
            return;
        }
        state.messages.retain(|tx| {
            !matches!(
                tx.try_send(message.clone()),
                Err(flume::TrySendError::Disconnected(_))
            )
        });
    }

    fn event(&self, event: PushRegistrationEvent) {
        let mut state = lock(&self.state);
        if state.events.is_empty() {
            if state.event_backlog.len() == EVENT_BACKLOG {
                state.event_backlog.pop_front();
            }
            state.event_backlog.push_back(event);
            return;
        }
        state.events.retain(|tx| {
            !matches!(
                tx.try_send(event.clone()),
                Err(flume::TrySendError::Disconnected(_))
            )
        });
    }

    /// Reports `current` when it differs from the last one seen.
    fn observe(&self, current: Option<PushRegistration>) {
        let event = {
            let mut state = lock(&self.state);
            let same = match (&state.last, &current) {
                (Some(a), Some(b)) => a.token == b.token && a.keys == b.keys,
                (None, None) => true,
                _ => false,
            };
            if same {
                return;
            }
            let event = current.as_ref().map_or(
                PushRegistrationEvent::Removed(PushProvider::WebPush),
                |registration| PushRegistrationEvent::Changed(registration.clone()),
            );
            state.last = current;
            event
        };
        self.event(event);
    }

    fn subscribe_messages(&self) -> flume::Receiver<PushMessage> {
        let (tx, rx) = flume::bounded(SUBSCRIBER_DEPTH);
        let mut state = lock(&self.state);
        for message in state.message_backlog.drain(..) {
            let _queued = tx.try_send(message);
        }
        state.messages.push(tx);
        rx
    }

    fn subscribe_events(&self) -> flume::Receiver<PushRegistrationEvent> {
        let (tx, rx) = flume::bounded(SUBSCRIBER_DEPTH);
        let mut state = lock(&self.state);
        for event in state.event_backlog.drain(..) {
            let _queued = tx.try_send(event);
        }
        state.events.push(tx);
        rx
    }
}

impl Inner {
    /// A `push` or `pushsubscriptionchange` entry of the worker's queue.
    pub(super) fn push_entry(&self, kind: &str, entry: &JsValue) {
        if kind == "pushsubscriptionchange" {
            let me = self.me();
            wasm_bindgen_futures::spawn_local(async move {
                let registration = me.js.borrow().registration.clone();
                if let Some(registration) = registration {
                    let current = subscription(&registration)
                        .await
                        .ok()
                        .flatten()
                        .and_then(|sub| registration_of(&sub));
                    me.push.observe(current);
                }
            });
            return;
        }
        let Some(map) = js::get(entry, "map").filter(JsValue::is_object) else {
            return;
        };
        let entries: Vec<(String, String)> = Object::entries(&Object::from(map))
            .iter()
            .filter_map(|pair| {
                let pair = js_sys::Array::from(&pair);
                Some((pair.get(0).as_string()?, pair.get(1).as_string()?))
            })
            .collect();
        let shown = js::get(entry, "shown").is_some_and(|v| v.is_truthy());
        let time = js::get(entry, "time")
            .and_then(|v| v.as_f64())
            .filter(|t| t.is_finite())
            .map_or_else(now, |t| {
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "a finite `Date.now()` value, far inside i64"
                )]
                let ms = t as i64;
                ms
            });
        let message = PushPayload::parse(entries).into_message(
            PushProvider::WebPush,
            shown,
            time < self.push.started_ms,
            time,
        );
        self.push.message(message);
    }
}

/// The record a tap on a pushed notification stands for (the worker has
/// no wire bytes for it): id, title, URL and user data.
pub(super) fn push_record(entry: &JsValue, id: &NotificationId) -> Option<Notification> {
    let push = js::get(entry, "push").filter(JsValue::is_object)?;
    let text = |key| js::get(&push, key).and_then(|v| v.as_string());
    let mut n = Notification::new(
        id.as_str(),
        text("title").unwrap_or_else(|| id.as_str().to_owned()),
    )
    .ok()?;
    n.url = text("url");
    n.user_data = text("ud");
    Some(n)
}

/// `registration.pushManager.getSubscription()`.
async fn subscription(registration: &JsValue) -> Result<Option<JsValue>, JsValue> {
    let manager =
        js::get(registration, "pushManager").ok_or_else(|| JsValue::from_str("no PushManager"))?;
    let sub = js::settle(js::call(&manager, "getSubscription", &[])?).await?;
    Ok(sub.is_object().then_some(sub))
}

/// The bytes of `sub.getKey(name)`.
fn key_bytes(sub: &JsValue, name: &str) -> Option<Vec<u8>> {
    let buffer = js::call(sub, "getKey", &[JsValue::from_str(name)]).ok()?;
    buffer
        .is_object()
        .then(|| Uint8Array::new(&buffer).to_vec())
}

fn registration_of(sub: &JsValue) -> Option<PushRegistration> {
    let endpoint = js::get(sub, "endpoint")?.as_string()?;
    let keys = match (key_bytes(sub, "p256dh"), key_bytes(sub, "auth")) {
        (Some(p256dh), Some(auth)) => Some(PushKeys {
            p256dh: b64url(&p256dh),
            auth: b64url(&auth),
        }),
        _ => None,
    };
    Some(PushRegistration {
        provider: PushProvider::WebPush,
        token: endpoint,
        environment: None,
        keys,
        distributor: None,
        temporary: false,
        registered_ms: now(),
    })
}

/// The `applicationServerKey` a subscription was made with.
fn server_key(sub: &JsValue) -> Option<Vec<u8>> {
    let options = js::get(sub, "options")?;
    let key = js::get(&options, "applicationServerKey")?;
    key.is_object().then(|| Uint8Array::new(&key).to_vec())
}

fn platform(err: &JsValue) -> PushError {
    if js::get(err, "name").and_then(|v| v.as_string()).as_deref() == Some("NotAllowedError") {
        return PushError::PermissionDenied;
    }
    PushError::Platform(PlatformError::message(js::message(err)))
}

/// The subscription for `key`: the current one when it was made with
/// it, else a new one (an old one with another key is dropped first).
async fn subscribe(registration: JsValue, key: Vec<u8>) -> Result<PushRegistration, PushError> {
    let manager = js::get(&registration, "pushManager")
        .ok_or(PushError::Unavailable(PushUnavailable::BrowserUnsupported))?;
    if let Some(sub) = subscription(&registration)
        .await
        .map_err(|e| platform(&e))?
    {
        if server_key(&sub).as_deref() == Some(key.as_slice()) {
            return registration_of(&sub)
                .ok_or_else(|| platform(&JsValue::from_str("subscription without endpoint")));
        }
        js::settle(js::call(&sub, "unsubscribe", &[]).map_err(|e| platform(&e))?)
            .await
            .map_err(|e| platform(&e))?;
    }
    let options = js::object();
    js::set(&options, "userVisibleOnly", &JsValue::TRUE);
    js::set(
        &options,
        "applicationServerKey",
        &Uint8Array::from(key.as_slice()).into(),
    );
    let sub = js::settle(js::call(&manager, "subscribe", &[options]).map_err(|e| platform(&e))?)
        .await
        .map_err(|e| platform(&e))?;
    registration_of(&sub)
        .ok_or_else(|| platform(&JsValue::from_str("subscription without endpoint")))
}

impl PushNotifications for WebNotifications {
    async fn capabilities(&self, ctx: HostCtx) -> PushCapabilities {
        self.inner.ready(&ctx).await;
        let inner = std::sync::Arc::clone(&self.inner);
        let availability = js::local(move || async move {
            let registration = inner.js.borrow().registration.clone();
            match registration {
                None => PushAvailability::NotConfigured,
                Some(r) if js::get(&r, "pushManager").is_some() => PushAvailability::Available,
                Some(_) => PushAvailability::Unsupported,
            }
        })
        .await
        .unwrap_or(PushAvailability::Unsupported);
        PushCapabilities {
            backend: "web".to_owned(),
            providers: vec![PushProviderStatus {
                provider: PushProvider::WebPush,
                availability,
            }],
            background_delivery: true,
            distributors: Vec::new(),
        }
    }

    /// `PushManager.subscribe` with `request.vapid_key`. Browsers ask
    /// for the notification permission here when it was never asked
    /// (Firefox and Safari only during a user gesture).
    async fn register(
        &self,
        ctx: HostCtx,
        request: PushRequest,
    ) -> Result<PushRegistration, PushError> {
        if !(request.providers.is_empty() || request.providers.contains(&PushProvider::WebPush)) {
            return Err(PushError::Unavailable(PushUnavailable::NoProviderCompiled));
        }
        let key = request
            .vapid_key
            .as_deref()
            .and_then(b64url_decode)
            .filter(|k| k.len() == 65 && k[0] == 4)
            .ok_or_else(|| {
                PushError::NotConfigured(
                    "vapid_key (uncompressed P-256 point, base64url)".to_owned(),
                )
            })?;
        self.inner.ready(&ctx).await;
        let inner = std::sync::Arc::clone(&self.inner);
        let result = js::local(move || async move {
            let registration = inner.js.borrow().registration.clone();
            let registration =
                registration.ok_or(PushError::Unavailable(PushUnavailable::NoServiceWorker))?;
            let registered = subscribe(registration, key).await?;
            inner.push.observe(Some(registered.clone()));
            Ok(registered)
        })
        .await;
        result.unwrap_or_else(|| Err(PushError::Platform(PlatformError::message("page closed"))))
    }

    async fn registration(&self, ctx: HostCtx) -> Result<Option<PushRegistration>, PushError> {
        self.inner.ready(&ctx).await;
        let inner = std::sync::Arc::clone(&self.inner);
        js::local(move || async move {
            let registration = inner.js.borrow().registration.clone();
            let Some(registration) = registration else {
                return Ok(None);
            };
            let current = subscription(&registration)
                .await
                .map_err(|e| platform(&e))?
                .and_then(|sub| registration_of(&sub));
            inner.push.observe(current.clone());
            Ok(current)
        })
        .await
        .unwrap_or(Ok(None))
    }

    async fn unregister(&self, ctx: HostCtx) -> Result<(), PushError> {
        self.inner.ready(&ctx).await;
        let inner = std::sync::Arc::clone(&self.inner);
        js::local(move || async move {
            let registration = inner.js.borrow().registration.clone();
            let Some(registration) = registration else {
                return Ok(());
            };
            if let Some(sub) = subscription(&registration)
                .await
                .map_err(|e| platform(&e))?
            {
                js::settle(js::call(&sub, "unsubscribe", &[]).map_err(|e| platform(&e))?)
                    .await
                    .map_err(|e| platform(&e))?;
            }
            inner.push.observe(None);
            Ok(())
        })
        .await
        .unwrap_or(Ok(()))
    }

    fn registrations(&self) -> flume::Receiver<PushRegistrationEvent> {
        self.inner.push.subscribe_events()
    }

    fn messages(&self) -> flume::Receiver<PushMessage> {
        let rx = self.inner.push.subscribe_messages();
        // Messages a closed page left in the worker's queue.
        let _started = self.inner.wait_ready();
        rx
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Unpadded base64url.
fn b64url(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0_u32, |acc, (i, b)| acc | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..=chunk.len() {
            out.push(char::from(ALPHABET[((n >> (18 - 6 * i)) & 0x3f) as usize]));
        }
    }
    out
}

/// base64url (or standard base64), padding optional.
fn b64url_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut acc = 0_u32;
    let mut bits = 0_u32;
    for c in text.trim().trim_end_matches('=').bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((acc >> bits) & 0xff).ok()?);
        }
    }
    Some(out)
}
