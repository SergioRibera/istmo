//! Apple Push Notification service: HTTP/2, token-based authentication.

use std::fmt;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use http::{HeaderValue, Method, Version};
use serde_json::{Map, Value, json};

use crate::jwt::{Es256, unix_now};
use crate::payload::{self, APNS_MAX_PAYLOAD};
use crate::sender::Delivered;
use crate::{
    CredentialsError, HttpRequest, HttpResponse, Message, MessageError, Priority, Provider,
    SendError, Transport, Visibility, b64,
};

/// Production host.
pub(crate) const PRODUCTION_URL: &str = "https://api.push.apple.com";
/// Development (sandbox) host.
pub(crate) const SANDBOX_URL: &str = "https://api.sandbox.push.apple.com";

/// A provider token is reused this long: APNs wants a new one no more
/// than every 20 minutes and no less than every 60.
const TOKEN_REUSE: Duration = Duration::from_secs(40 * 60);

/// Longest device token accepted, in hex digits (tokens have variable
/// length; today 64).
const MAX_TOKEN_LEN: usize = 200;

/// The APNs environment a device token belongs to (the app's
/// `aps-environment` entitlement). `istmo-notifications` reports it
/// with the token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApnsEnvironment {
    /// `development`: builds signed with a development profile.
    Sandbox,
    /// `production`: TestFlight, App Store, ad hoc and enterprise builds.
    Production,
}

impl ApnsEnvironment {
    /// `sandbox` or `production` (the device side's names).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sandbox => "sandbox",
            Self::Production => "production",
        }
    }
}

/// A token-signing key from Apple Developer (Certificates, Identifiers
/// & Profiles > Keys, with the Apple Push Notifications service
/// enabled): the `.p8` file, its Key ID and the Team ID.
pub struct ApnsKey {
    signer: Es256,
    key_id: String,
    team_id: String,
}

impl fmt::Debug for ApnsKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApnsKey")
            .field("key_id", &self.key_id)
            .field("team_id", &self.team_id)
            .finish_non_exhaustive()
    }
}

impl ApnsKey {
    /// From the text of an `AuthKey_<KEYID>.p8` file.
    pub fn from_p8_pem(pem: &str, key_id: &str, team_id: &str) -> Result<Self, CredentialsError> {
        let der = b64::pem_body(pem, "PRIVATE KEY")
            .ok_or(CredentialsError::Malformed("not a PEM private key"))?;
        Self::from_pkcs8_der(&der, key_id, team_id)
    }

    /// From the PKCS#8 DER bytes of the key.
    pub fn from_pkcs8_der(
        der: &[u8],
        key_id: &str,
        team_id: &str,
    ) -> Result<Self, CredentialsError> {
        if !is_apple_id(key_id) {
            return Err(CredentialsError::Malformed("key id"));
        }
        if !is_apple_id(team_id) {
            return Err(CredentialsError::Malformed("team id"));
        }
        Ok(Self {
            signer: Es256::from_pkcs8(der)?,
            key_id: key_id.to_owned(),
            team_id: team_id.to_owned(),
        })
    }

    fn provider_token(&self) -> Result<String, CredentialsError> {
        self.signer.sign(
            &json!({"alg": "ES256", "kid": self.key_id}),
            &json!({"iss": self.team_id, "iat": unix_now()}),
        )
    }
}

/// Apple ids are 10 upper-case alphanumerics; accept a little more.
fn is_apple_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 16 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Sends to APNs for one app (`topic` = its bundle id).
///
/// Cheap to share: keep one per process so the provider token and the
/// HTTP/2 connection are reused.
pub struct ApnsClient<T> {
    transport: T,
    key: ApnsKey,
    topic: String,
    production_url: String,
    sandbox_url: String,
    token: Mutex<Option<(String, Instant)>>,
}

impl<T> fmt::Debug for ApnsClient<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApnsClient")
            .field("key", &self.key)
            .field("topic", &self.topic)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "reqwest")]
impl ApnsClient<crate::ReqwestTransport> {
    /// A client over [`crate::ReqwestTransport`].
    pub fn new(key: ApnsKey, topic: impl Into<String>) -> Result<Self, SendError> {
        Self::with_transport(crate::ReqwestTransport::new()?, key, topic)
    }
}

impl<T: Transport> ApnsClient<T> {
    /// A client over `transport`. `topic` is the app's bundle id.
    pub fn with_transport(
        transport: T,
        key: ApnsKey,
        topic: impl Into<String>,
    ) -> Result<Self, SendError> {
        let topic = topic.into();
        let valid = !topic.is_empty()
            && topic.len() <= 255
            && topic
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
        if !valid {
            return Err(MessageError::Field("topic").into());
        }
        Ok(Self {
            transport,
            key,
            topic,
            production_url: PRODUCTION_URL.to_owned(),
            sandbox_url: SANDBOX_URL.to_owned(),
            token: Mutex::new(None),
        })
    }

    /// Other base URLs (a test server).
    #[must_use]
    pub fn with_base_urls(
        mut self,
        production: impl Into<String>,
        sandbox: impl Into<String>,
    ) -> Self {
        self.production_url = production.into();
        self.sandbox_url = sandbox.into();
        self
    }

    /// Sends `message` to the device `token` (hex, as the device side
    /// reports it) in `environment`.
    pub async fn send(
        &self,
        token: &str,
        environment: ApnsEnvironment,
        message: &Message,
    ) -> Result<Delivered, SendError> {
        if token.is_empty()
            || token.len() > MAX_TOKEN_LEN
            || !token.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(MessageError::BadTarget("APNs device token is not hex").into());
        }
        message.validate()?;
        let id = payload::resolve_id(message)?;
        let body = apns_payload(message, id.as_deref());
        if body.len() > APNS_MAX_PAYLOAD {
            return Err(payload::too_large(Provider::Apns, body.len(), APNS_MAX_PAYLOAD).into());
        }
        let request = self.request(token, environment, message, body)?;
        let response = self.transport.send(request).await?;
        self.outcome(&response, id)
    }

    fn request(
        &self,
        token: &str,
        environment: ApnsEnvironment,
        message: &Message,
        body: Vec<u8>,
    ) -> Result<HttpRequest, SendError> {
        let base = match environment {
            ApnsEnvironment::Production => &self.production_url,
            ApnsEnvironment::Sandbox => &self.sandbox_url,
        };
        let background = message.alert.is_none();
        // Apple: background pushes always go at priority 5.
        let priority = if background || message.effective_priority() == Priority::Normal {
            "5"
        } else {
            "10"
        };
        let mut builder = http::Request::builder()
            .method(Method::POST)
            .uri(format!("{base}/3/device/{token}"))
            .version(Version::HTTP_2)
            .header(
                "authorization",
                format!("bearer {}", self.provider_token()?),
            )
            .header("apns-topic", &self.topic)
            .header(
                "apns-push-type",
                if background { "background" } else { "alert" },
            )
            .header("apns-priority", priority)
            .header(http::header::CONTENT_TYPE, "application/json");
        if let Some(ttl) = message.ttl {
            // 0 = one attempt, never stored.
            let expiration = if ttl.is_zero() {
                0
            } else {
                unix_now().saturating_add(ttl.as_secs().max(1))
            };
            builder = builder.header("apns-expiration", expiration.to_string());
        }
        if let Some(key) = &message.collapse_key {
            let value =
                HeaderValue::from_str(key).map_err(|_| MessageError::Field("collapse_key"))?;
            builder = builder.header("apns-collapse-id", value);
        }
        builder
            .body(body)
            .map_err(|_| MessageError::Field("request").into())
    }

    /// The cached provider token, or a new one.
    fn provider_token(&self) -> Result<String, CredentialsError> {
        let mut slot = self
            .token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((token, issued)) = slot.as_ref()
            && issued.elapsed() < TOKEN_REUSE
        {
            return Ok(token.clone());
        }
        let token = self.key.provider_token()?;
        *slot = Some((token.clone(), Instant::now()));
        drop(slot);
        Ok(token)
    }

    fn forget_provider_token(&self) {
        *self
            .token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    fn outcome(&self, response: &HttpResponse, id: Option<String>) -> Result<Delivered, SendError> {
        let status = response.status().as_u16();
        if status == 200 {
            return Ok(Delivered {
                provider: Provider::Apns,
                message_id: response
                    .headers()
                    .get("apns-id")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned),
                notification_id: id,
            });
        }
        let body: Value = serde_json::from_slice(response.body()).unwrap_or(Value::Null);
        let reason = body
            .get("reason")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let provider = Provider::Apns;
        Err(match (status, reason.as_deref()) {
            (410, _) => SendError::Gone {
                provider,
                reason: reason.unwrap_or_else(|| "Unregistered".to_owned()),
                since_ms: body.get("timestamp").and_then(Value::as_i64),
            },
            (400, Some(r @ ("BadDeviceToken" | "DeviceTokenNotForTopic"))) => {
                SendError::WrongToken {
                    provider,
                    reason: r.to_owned(),
                }
            }
            (403, r) => {
                if matches!(r, Some("ExpiredProviderToken" | "InvalidProviderToken")) {
                    self.forget_provider_token();
                }
                SendError::Auth {
                    provider,
                    status,
                    reason,
                }
            }
            (413, _) => SendError::TooLarge { provider },
            (429, _) => SendError::RateLimited {
                provider,
                retry_after: crate::error::retry_after(response),
            },
            (500..=599, _) => SendError::Unavailable {
                provider,
                status,
                retry_after: crate::error::retry_after(response),
            },
            _ => SendError::Rejected {
                provider,
                status,
                reason,
            },
        })
    }
}

/// The APNs JSON payload: `aps` plus the convention keys and app data
/// as peers (the alert text lives in `aps.alert` only).
pub(crate) fn apns_payload(message: &Message, id: Option<&str>) -> Vec<u8> {
    let mut aps = Map::new();
    if let Some(alert) = &message.alert {
        let mut text = Map::new();
        text.insert("title".into(), Value::String(alert.title.clone()));
        if let Some(v) = &alert.subtitle {
            text.insert("subtitle".into(), Value::String(v.clone()));
        }
        if let Some(v) = &alert.body {
            text.insert("body".into(), Value::String(v.clone()));
        }
        aps.insert("alert".into(), Value::Object(text));
        if alert.sound {
            aps.insert("sound".into(), Value::String("default".into()));
        }
        if let Some(badge) = alert.badge {
            aps.insert("badge".into(), Value::from(badge));
        }
        if let Some(group) = &alert.group {
            aps.insert("thread-id".into(), Value::String(group.clone()));
        }
        let category = match alert.visibility {
            Visibility::Public => payload::APPLE_CATEGORY_PUBLIC,
            Visibility::Private => payload::APPLE_CATEGORY_PRIVATE,
            Visibility::Secret => payload::APPLE_CATEGORY_SECRET,
        };
        aps.insert("category".into(), Value::String(category.into()));
        // Lets an app's notification service extension adjust it.
        aps.insert("mutable-content".into(), Value::from(1));
    } else {
        aps.insert("content-available".into(), Value::from(1));
    }
    let mut root = Map::new();
    root.insert("aps".into(), Value::Object(aps));
    for (key, value) in payload::data_map(message, id) {
        if matches!(
            key.as_str(),
            payload::TITLE | payload::SUBTITLE | payload::BODY
        ) {
            continue;
        }
        root.insert(key, Value::String(value));
    }
    Value::Object(root).to_string().into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Alert;

    #[test]
    fn alert_payload_has_aps_and_peers() {
        let message = Message::alert(
            Alert::new("T")
                .with_body("B")
                .with_group("g")
                .with_url("myos://x")
                .with_visibility(Visibility::Public),
        )
        .with_user_data("ud")
        .with_data("k", "v");
        let json: Value = serde_json::from_slice(&apns_payload(&message, Some("id-1"))).unwrap();
        assert_eq!(json["aps"]["alert"]["title"], "T");
        assert_eq!(json["aps"]["alert"]["body"], "B");
        assert_eq!(json["aps"]["thread-id"], "g");
        assert_eq!(json["aps"]["category"], "istmo.push.public");
        assert_eq!(json["aps"]["sound"], "default");
        assert_eq!(json["istmo.id"], "id-1");
        assert_eq!(json["istmo.url"], "myos://x");
        assert_eq!(json["istmo.ud"], "ud");
        assert_eq!(json["k"], "v");
        assert!(json.get("istmo.title").is_none());
    }

    #[test]
    fn data_payload_is_a_background_push() {
        let message = Message::data().with_data("sync", "1");
        let json: Value = serde_json::from_slice(&apns_payload(&message, None)).unwrap();
        assert_eq!(json["aps"], json!({"content-available": 1}));
        assert_eq!(json["sync"], "1");
    }
}
