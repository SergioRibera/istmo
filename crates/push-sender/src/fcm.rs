//! Firebase Cloud Messaging HTTP v1 with a service account.

use std::fmt;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use http::Method;
use serde_json::{Map, Value, json};

use crate::jwt::{Rs256, unix_now};
use crate::payload::{self, FCM_MAX_PAYLOAD};
use crate::sender::Delivered;
use crate::{
    CredentialsError, HttpResponse, Message, MessageError, Priority, Provider, SendError,
    Transport, b64,
};

/// FCM API base URL.
pub(crate) const FCM_URL: &str = "https://fcm.googleapis.com";
/// Google's OAuth2 token endpoint (the default `token_uri`).
pub(crate) const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
/// OAuth2 scope of the send API.
pub(crate) const SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";
/// `grant_type` of the JWT bearer flow (already form-encoded).
const GRANT_TYPE: &str = "urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer";
/// Lifetime asked for the assertion (Google's maximum).
const ASSERTION_LIFETIME: u64 = 3600;
/// An access token is renewed this long before it expires.
const RENEW_BEFORE: Duration = Duration::from_secs(5 * 60);
/// Longest registration token accepted.
const MAX_TOKEN_LEN: usize = 4096;

/// A Google service account key.
///
/// The JSON file from the Firebase console: Project settings > Service
/// accounts > Generate new private key. Only `client_email`, `private_key`, `private_key_id`,
/// `token_uri` and `project_id` are read.
pub struct ServiceAccount {
    client_email: String,
    key_id: Option<String>,
    signer: Rs256,
    token_uri: String,
    project_id: Option<String>,
}

impl fmt::Debug for ServiceAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceAccount")
            .field("client_email", &self.client_email)
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

impl ServiceAccount {
    /// Parses the key file's JSON text.
    pub fn from_json(text: &str) -> Result<Self, CredentialsError> {
        let json: Value = serde_json::from_str(text)
            .map_err(|_| CredentialsError::Malformed("service account is not JSON"))?;
        let field = |name: &'static str| json.get(name).and_then(Value::as_str);
        let client_email = field("client_email")
            .ok_or(CredentialsError::MissingField("client_email"))?
            .to_owned();
        let pem = field("private_key").ok_or(CredentialsError::MissingField("private_key"))?;
        let der = b64::pem_body(pem, "PRIVATE KEY")
            .ok_or(CredentialsError::Malformed("private_key is not PEM"))?;
        Ok(Self {
            client_email,
            key_id: field("private_key_id").map(str::to_owned),
            signer: Rs256::from_pkcs8(&der)?,
            token_uri: field("token_uri").unwrap_or(TOKEN_URL).to_owned(),
            project_id: field("project_id").map(str::to_owned),
        })
    }

    fn assertion(&self) -> Result<String, CredentialsError> {
        let mut header = json!({"alg": "RS256", "typ": "JWT"});
        if let Some(kid) = &self.key_id {
            header["kid"] = Value::String(kid.clone());
        }
        let iat = unix_now();
        self.signer.sign(
            &header,
            &json!({
                "iss": self.client_email,
                "scope": SCOPE,
                "aud": self.token_uri,
                "iat": iat,
                "exp": iat + ASSERTION_LIFETIME,
            }),
        )
    }
}

/// Sends to FCM for one Firebase project.
///
/// Keep one per process: the OAuth2 access token is cached until five
/// minutes before it expires.
pub struct FcmClient<T> {
    transport: T,
    account: ServiceAccount,
    project_id: String,
    base_url: String,
    access: Mutex<Option<(String, Instant)>>,
}

impl<T> fmt::Debug for FcmClient<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FcmClient")
            .field("account", &self.account)
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "reqwest")]
impl FcmClient<crate::ReqwestTransport> {
    /// A client over [`crate::ReqwestTransport`], for the account's
    /// `project_id`.
    pub fn new(account: ServiceAccount) -> Result<Self, SendError> {
        Self::with_transport(crate::ReqwestTransport::new()?, account)
    }
}

impl<T: Transport> FcmClient<T> {
    /// A client over `transport`, for the account's `project_id`.
    pub fn with_transport(transport: T, account: ServiceAccount) -> Result<Self, SendError> {
        let project_id = account
            .project_id
            .clone()
            .ok_or(CredentialsError::MissingField("project_id"))?;
        Ok(Self {
            transport,
            account,
            project_id,
            base_url: FCM_URL.to_owned(),
            access: Mutex::new(None),
        })
    }

    /// Another project id (or number) than the key file's.
    #[must_use]
    pub fn with_project_id(mut self, project_id: impl Into<String>) -> Self {
        self.project_id = project_id.into();
        self
    }

    /// Another API base URL (a test server). The token endpoint is the
    /// key file's `token_uri`.
    #[must_use]
    pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    /// Sends `message` to the registration `token` the device reported.
    ///
    /// It goes as a data message at `HIGH` priority by default, so the
    /// app's messaging service runs while the app is in the background
    /// or closed and renders it through the app's channels.
    pub async fn send(&self, token: &str, message: &Message) -> Result<Delivered, SendError> {
        if token.is_empty()
            || token.len() > MAX_TOKEN_LEN
            || !token.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(MessageError::BadTarget("FCM token").into());
        }
        message.validate()?;
        let id = payload::resolve_id(message)?;
        let map = payload::data_map(message, id.as_deref());
        let size: usize = map.iter().map(|(k, v)| k.len() + v.len()).sum();
        if size > FCM_MAX_PAYLOAD {
            return Err(payload::too_large(Provider::Fcm, size, FCM_MAX_PAYLOAD).into());
        }
        let body = fcm_body(token, message, &map);
        let access = self.access_token().await?;
        let request = http::Request::builder()
            .method(Method::POST)
            .uri(format!(
                "{}/v1/projects/{}/messages:send",
                self.base_url, self.project_id
            ))
            .header(http::header::AUTHORIZATION, format!("Bearer {access}"))
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(body)
            .map_err(|_| MessageError::Field("request"))?;
        let response = self.transport.send(request).await?;
        self.outcome(&response, id)
    }

    /// The cached access token, or a new one from the token endpoint.
    async fn access_token(&self) -> Result<String, SendError> {
        let cached = self
            .lock_access()
            .as_ref()
            .filter(|(_, expires)| expires.saturating_duration_since(Instant::now()) > RENEW_BEFORE)
            .map(|(token, _)| token.clone());
        if let Some(token) = cached {
            return Ok(token);
        }
        let assertion = self.account.assertion()?;
        let request = http::Request::builder()
            .method(Method::POST)
            .uri(&self.account.token_uri)
            .header(
                http::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(format!("grant_type={GRANT_TYPE}&assertion={assertion}").into_bytes())
            .map_err(|_| CredentialsError::Malformed("token_uri"))?;
        let response = self.transport.send(request).await?;
        let status = response.status().as_u16();
        let json: Value = serde_json::from_slice(response.body()).unwrap_or(Value::Null);
        if status != 200 {
            let reason = json.get("error").and_then(Value::as_str).map(str::to_owned);
            return Err(if status >= 500 {
                SendError::Unavailable {
                    provider: Provider::Fcm,
                    status,
                    retry_after: crate::error::retry_after(&response),
                }
            } else {
                SendError::Auth {
                    provider: Provider::Fcm,
                    status,
                    reason,
                }
            });
        }
        let token = json
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or(CredentialsError::Malformed(
                "token response without access_token",
            ))?
            .to_owned();
        let lifetime = json
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(ASSERTION_LIFETIME);
        *self.lock_access() = Some((
            token.clone(),
            Instant::now() + Duration::from_secs(lifetime),
        ));
        Ok(token)
    }

    fn lock_access(&self) -> std::sync::MutexGuard<'_, Option<(String, Instant)>> {
        self.access
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn outcome(&self, response: &HttpResponse, id: Option<String>) -> Result<Delivered, SendError> {
        let status = response.status().as_u16();
        let json: Value = serde_json::from_slice(response.body()).unwrap_or(Value::Null);
        if status == 200 {
            return Ok(Delivered {
                provider: Provider::Fcm,
                message_id: json.get("name").and_then(Value::as_str).map(str::to_owned),
                notification_id: id,
            });
        }
        let error = json.get("error");
        let code = error
            .and_then(|e| e.get("details"))
            .and_then(Value::as_array)
            .and_then(|details| {
                details.iter().find(|d| {
                    d.get("@type").and_then(Value::as_str)
                        == Some("type.googleapis.com/google.firebase.fcm.v1.FcmError")
                })
            })
            .and_then(|d| d.get("errorCode"))
            .and_then(Value::as_str);
        let reason = code
            .or_else(|| error.and_then(|e| e.get("status")).and_then(Value::as_str))
            .map(str::to_owned);
        let provider = Provider::Fcm;
        Err(match (code, status) {
            (Some("UNREGISTERED"), _) => SendError::Gone {
                provider,
                reason: "UNREGISTERED".to_owned(),
                since_ms: None,
            },
            (Some("SENDER_ID_MISMATCH"), _) => SendError::WrongToken {
                provider,
                reason: "SENDER_ID_MISMATCH".to_owned(),
            },
            (Some("THIRD_PARTY_AUTH_ERROR"), _) | (_, 403) => SendError::Auth {
                provider,
                status,
                reason,
            },
            (_, 401) => {
                *self.lock_access() = None;
                SendError::Auth {
                    provider,
                    status,
                    reason,
                }
            }
            (Some("QUOTA_EXCEEDED"), _) | (_, 429) => SendError::RateLimited {
                provider,
                retry_after: crate::error::retry_after(response),
            },
            (Some("UNAVAILABLE" | "INTERNAL"), _) | (_, 500..=599) => SendError::Unavailable {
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

/// The `messages:send` body: a data message with Android options.
fn fcm_body(
    token: &str,
    message: &Message,
    map: &std::collections::BTreeMap<String, String>,
) -> Vec<u8> {
    let mut android = Map::new();
    android.insert(
        "priority".into(),
        Value::String(
            match message.effective_priority() {
                Priority::High => "HIGH",
                Priority::Normal => "NORMAL",
            }
            .into(),
        ),
    );
    if let Some(ttl) = message.ttl {
        android.insert("ttl".into(), Value::String(format!("{}s", ttl.as_secs())));
    }
    if let Some(key) = &message.collapse_key {
        android.insert("collapse_key".into(), Value::String(key.clone()));
    }
    let data: Map<String, Value> = map
        .iter()
        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
        .collect();
    json!({
        "message": {
            "token": token,
            "data": data,
            "android": android,
        }
    })
    .to_string()
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::Alert;

    #[test]
    fn body_is_a_data_message_with_android_options() {
        let message = Message::alert(Alert::new("T").with_channel("messages"))
            .with_ttl(Duration::from_secs(90))
            .with_collapse_key("chat-7");
        let map = payload::data_map(&message, Some("n-1"));
        let json: Value = serde_json::from_slice(&fcm_body("tok", &message, &map)).unwrap();
        let m = &json["message"];
        assert_eq!(m["token"], "tok");
        assert!(m.get("notification").is_none());
        assert_eq!(m["data"]["istmo.title"], "T");
        assert_eq!(m["data"]["istmo.channel"], "messages");
        assert_eq!(m["android"]["priority"], "HIGH");
        assert_eq!(m["android"]["ttl"], "90s");
        assert_eq!(m["android"]["collapse_key"], "chat-7");
    }
}
