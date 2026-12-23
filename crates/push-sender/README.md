# istmo-push-sender

Server-side sender for the push messages `istmo-notifications` (feature
`push`) receives on devices. Pure Rust, no istmo runtime.

| Provider | Auth | Notes |
|---|---|---|
| APNs | `.p8` key, ES256 provider token (reused 40 min) | HTTP/2, `apns-push-type`, priority, `apns-collapse-id`, `apns-expiration` |
| FCM HTTP v1 | service account, RS256 assertion, cached OAuth2 access token | data messages at `HIGH` priority, `ttl`, `collapse_key` |
| Web Push | VAPID (RFC 8292) | RFC 8291 `aes128gcm`, `TTL`, `Urgency`, `Topic` |
| UnifiedPush | VAPID, optional for some distributors | same protocol as Web Push |

```rust,no_run
use istmo_push_sender::{Alert, FcmClient, Message, ServiceAccount, Visibility};

# async fn demo(key_json: &str, token: &str) -> Result<(), istmo_push_sender::SendError> {
let fcm = FcmClient::new(ServiceAccount::from_json(key_json)?)?;
let message = Message::alert(
    Alert::new("New message from your coach")
        .with_channel("messages")
        .with_visibility(Visibility::Private),
)
.with_id("msg-42");
if let Err(err) = fcm.send(token, &message).await {
    if err.drop_token() {
        // delete the token: it will never work again
    }
}
# Ok(()) }
```

* `SendError::drop_token()` is true for APNs 410 / `BadDeviceToken` /
  `DeviceTokenNotForTopic`, FCM `UNREGISTERED` / `SENDER_ID_MISMATCH`,
  and Web Push / UnifiedPush 404 / 410.
* `is_retryable()` / `retry_after()` cover 429 and 5xx.
* Nothing is logged; no error carries a token, an endpoint or payload
  text.
* `Transport` is the HTTP seam; `ReqwestTransport` (default feature
  `reqwest`, rustls with ring) needs Tokio.
* Web Push endpoints come from devices: the default `EndpointPolicy`
  posts only to `https` hosts that are not `localhost` or private IP
  literals. Check resolved addresses in your transport too.

What the app owner configures: an APNs key (Key ID, Team ID, the app's
bundle id as topic), a Firebase service-account key for the project the
Android app's Firebase values come from, and a VAPID key pair whose
public half the web app and UnifiedPush registrations use
(`VapidKey::generate`).

License: MIT OR Apache-2.0.
