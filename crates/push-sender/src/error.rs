//! Typed failures. No message here carries a device token, an endpoint
//! URL or payload content: only provider status codes and reason names.

use std::fmt;
use std::time::Duration;

/// The push service a token belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Provider {
    /// Apple Push Notification service.
    Apns,
    /// Firebase Cloud Messaging.
    Fcm,
    /// A browser's Web Push service.
    WebPush,
    /// A UnifiedPush distributor's endpoint.
    UnifiedPush,
}

impl Provider {
    /// Stable lowercase name: `apns`, `fcm`, `webpush`, `unifiedpush`
    /// (the names `istmo-notifications` reports on the device).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Apns => "apns",
            Self::Fcm => "fcm",
            Self::WebPush => "webpush",
            Self::UnifiedPush => "unifiedpush",
        }
    }
}

impl fmt::Display for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A [`crate::Message`] that cannot be sent as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MessageError {
    /// A data key the payload convention or the provider reserves
    /// (`istmo.*`, `from`, `message_type`, `google.*`, `gcm.*`).
    ReservedKey(String),
    /// A field is empty or over its limit; carries the field name.
    Field(&'static str),
    /// The encoded payload is over the provider's limit.
    TooLarge {
        /// Which provider.
        provider: Provider,
        /// Encoded size.
        size: usize,
        /// The limit.
        limit: usize,
    },
    /// The device token or subscription is malformed (never echoed).
    BadTarget(&'static str),
}

impl fmt::Display for MessageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReservedKey(key) => write!(f, "data key `{key}` is reserved"),
            Self::Field(field) => write!(f, "message field `{field}` is empty or too long"),
            Self::TooLarge {
                provider,
                size,
                limit,
            } => write!(
                f,
                "{provider} payload is {size} bytes, over the limit of {limit}"
            ),
            Self::BadTarget(what) => write!(f, "malformed target: {what}"),
        }
    }
}

impl std::error::Error for MessageError {}

/// A key or credentials file that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CredentialsError {
    /// Not PEM / base64 / JSON as expected.
    Malformed(&'static str),
    /// A required field is missing from a service-account file.
    MissingField(&'static str),
    /// The key was parsed but the crypto library refused it (wrong curve,
    /// wrong algorithm, no public key in the PKCS#8 document).
    Rejected(&'static str),
    /// Signing failed.
    Signing,
}

impl fmt::Display for CredentialsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(what) => write!(f, "malformed credentials: {what}"),
            Self::MissingField(field) => write!(f, "credentials lack `{field}`"),
            Self::Rejected(what) => write!(f, "key rejected: {what}"),
            Self::Signing => f.write_str("signing failed"),
        }
    }
}

impl std::error::Error for CredentialsError {}

/// The HTTP exchange itself failed (connect, TLS, I/O, timeout).
#[derive(Debug)]
pub struct TransportError {
    message: String,
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl TransportError {
    /// A failure described by `message`. Do not put URLs in it: push
    /// URLs carry device tokens.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            source: None,
        }
    }

    /// A failure with its cause.
    #[must_use]
    pub fn with_source(
        message: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self {
            message: message.into(),
            source: Some(Box::new(source)),
        }
    }
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TransportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_deref()
            .map(|e| e as &(dyn std::error::Error + 'static))
    }
}

/// Why a send failed.
///
/// Act on it with [`Self::drop_token`] (delete the token or endpoint),
/// [`Self::retry_after`] / [`Self::is_retryable`] (try again later), or
/// fix the configuration ([`Self::Auth`], [`Self::Credentials`],
/// [`Self::Rejected`]).
#[derive(Debug)]
#[non_exhaustive]
pub enum SendError {
    /// The token or endpoint is no longer valid: delete it. APNs 410
    /// (`Unregistered`, `ExpiredToken`), FCM `UNREGISTERED`, Web Push /
    /// UnifiedPush 404 and 410.
    Gone {
        /// Which provider.
        provider: Provider,
        /// Provider reason name.
        reason: String,
        /// APNs: when the token stopped being valid, Unix milliseconds.
        since_ms: Option<i64>,
    },
    /// The token does not belong to this app, environment or sender:
    /// delete it for this sender. APNs `BadDeviceToken` (also a sandbox
    /// token sent to production), `DeviceTokenNotForTopic`; FCM
    /// `SENDER_ID_MISMATCH`.
    WrongToken {
        /// Which provider.
        provider: Provider,
        /// Provider reason name.
        reason: String,
    },
    /// The provider refused the request as malformed; fix the message or
    /// the configuration (APNs other 400s, FCM `INVALID_ARGUMENT`).
    Rejected {
        /// Which provider.
        provider: Provider,
        /// HTTP status.
        status: u16,
        /// Provider reason name, when it gave one.
        reason: Option<String>,
    },
    /// The provider rejected the server's credentials (APNs provider
    /// token, FCM access token or `THIRD_PARTY_AUTH_ERROR`, VAPID).
    Auth {
        /// Which provider.
        provider: Provider,
        /// HTTP status.
        status: u16,
        /// Provider reason name, when it gave one.
        reason: Option<String>,
    },
    /// Payload over the provider's limit (HTTP 413 or checked locally).
    TooLarge {
        /// Which provider.
        provider: Provider,
    },
    /// Too many requests (429); wait before trying again.
    RateLimited {
        /// Which provider.
        provider: Provider,
        /// `Retry-After`, when given.
        retry_after: Option<Duration>,
    },
    /// The provider is down or failing (5xx); retry with back-off.
    Unavailable {
        /// Which provider.
        provider: Provider,
        /// HTTP status.
        status: u16,
        /// `Retry-After`, when given.
        retry_after: Option<Duration>,
    },
    /// The message cannot be sent as it is.
    Message(MessageError),
    /// The configured key or service account cannot be used.
    Credentials(CredentialsError),
    /// The HTTP exchange failed.
    Transport(TransportError),
    /// No client for the target's provider is configured in the
    /// [`crate::Sender`].
    NotConfigured(Provider),
}

impl SendError {
    /// Whether the token or endpoint must be deleted (it will never work
    /// again with this sender).
    #[must_use]
    pub const fn drop_token(&self) -> bool {
        matches!(self, Self::Gone { .. } | Self::WrongToken { .. })
    }

    /// Whether trying the same send later may succeed.
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. } | Self::Unavailable { .. } | Self::Transport(_)
        )
    }

    /// The delay the provider asked for, when it gave one.
    #[must_use]
    pub const fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::RateLimited { retry_after, .. } | Self::Unavailable { retry_after, .. } => {
                *retry_after
            }
            _ => None,
        }
    }
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gone {
                provider, reason, ..
            } => write!(f, "{provider}: token no longer valid ({reason})"),
            Self::WrongToken { provider, reason } => {
                write!(f, "{provider}: token not valid for this sender ({reason})")
            }
            Self::Rejected {
                provider,
                status,
                reason,
            } => write!(
                f,
                "{provider}: request rejected with {status} ({})",
                reason.as_deref().unwrap_or("no reason")
            ),
            Self::Auth {
                provider,
                status,
                reason,
            } => write!(
                f,
                "{provider}: credentials rejected with {status} ({})",
                reason.as_deref().unwrap_or("no reason")
            ),
            Self::TooLarge { provider } => write!(f, "{provider}: payload too large"),
            Self::RateLimited { provider, .. } => write!(f, "{provider}: rate limited"),
            Self::Unavailable {
                provider, status, ..
            } => write!(f, "{provider}: service unavailable ({status})"),
            Self::Message(err) => err.fmt(f),
            Self::Credentials(err) => err.fmt(f),
            Self::Transport(err) => write!(f, "transport: {err}"),
            Self::NotConfigured(provider) => write!(f, "no {provider} client configured"),
        }
    }
}

impl std::error::Error for SendError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Message(err) => Some(err),
            Self::Credentials(err) => Some(err),
            Self::Transport(err) => Some(err),
            _ => None,
        }
    }
}

impl From<MessageError> for SendError {
    fn from(err: MessageError) -> Self {
        Self::Message(err)
    }
}

impl From<CredentialsError> for SendError {
    fn from(err: CredentialsError) -> Self {
        Self::Credentials(err)
    }
}

impl From<TransportError> for SendError {
    fn from(err: TransportError) -> Self {
        Self::Transport(err)
    }
}

/// `Retry-After` in seconds (the HTTP-date form is ignored).
pub(crate) fn retry_after(response: &crate::HttpResponse) -> Option<Duration> {
    response
        .headers()
        .get(http::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_gone_and_wrong_token_drop() {
        let gone = SendError::Gone {
            provider: Provider::Apns,
            reason: "Unregistered".into(),
            since_ms: Some(1),
        };
        assert!(gone.drop_token());
        assert!(!gone.is_retryable());
        let busy = SendError::Unavailable {
            provider: Provider::Fcm,
            status: 503,
            retry_after: Some(Duration::from_secs(9)),
        };
        assert!(!busy.drop_token());
        assert!(busy.is_retryable());
        assert_eq!(busy.retry_after(), Some(Duration::from_secs(9)));
    }
}
