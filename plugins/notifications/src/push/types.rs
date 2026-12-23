//! Wire types of the push contract. Names carry a `Push` prefix: every
//! message type of the crate shares one namespace in the extractor.

use istmo_macros::message;

use crate::{InvalidField, PlatformError};

/// A push service.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PushProvider {
    /// Apple Push Notification service.
    Apns,
    /// Firebase Cloud Messaging.
    Fcm,
    /// A UnifiedPush distributor.
    UnifiedPush,
    /// The browser's Web Push service.
    WebPush,
}

impl PushProvider {
    /// `apns`, `fcm`, `unifiedpush`, `webpush` (the server crate's names).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Apns => "apns",
            Self::Fcm => "fcm",
            Self::UnifiedPush => "unifiedpush",
            Self::WebPush => "webpush",
        }
    }
}

impl std::fmt::Display for PushProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The APNs environment a token belongs to.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PushEnvironment {
    /// `aps-environment = development`.
    Sandbox,
    /// `aps-environment = production` (also App Store builds, which
    /// carry no provisioning profile).
    Production,
}

/// What [`crate::push::PushNotifications::register`] asks for.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct PushRequest {
    /// Providers to try, in order; empty = every provider compiled in,
    /// in the platform's order (Android: FCM, then UnifiedPush).
    pub providers: Vec<PushProvider>,
    /// VAPID public key of the app server (uncompressed P-256 point,
    /// base64url). Required on the web; UnifiedPush passes it to the
    /// distributor (some require it).
    pub vapid_key: Option<String>,
    /// UnifiedPush: let the user pick a distributor when none is saved
    /// and several are installed (needs an activity); `false` takes the
    /// default one.
    pub pick_distributor: bool,
}

impl PushRequest {
    /// Every provider, with the server's VAPID key.
    #[must_use]
    pub fn with_vapid_key(mut self, key: impl Into<String>) -> Self {
        self.vapid_key = Some(key.into());
        self
    }

    /// Only these providers, in this order.
    #[must_use]
    pub fn with_providers(mut self, providers: impl IntoIterator<Item = PushProvider>) -> Self {
        self.providers = providers.into_iter().collect();
        self
    }
}

/// Encryption keys of a Web Push or UnifiedPush registration (RFC 8291),
/// base64url without padding.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PushKeys {
    /// The device's P-256 public key, uncompressed.
    pub p256dh: String,
    /// The 16-byte authentication secret.
    pub auth: String,
}

/// What the app server needs to reach this installation.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PushRegistration {
    /// Which provider.
    pub provider: PushProvider,
    /// APNs device token (lowercase hex), FCM registration token, or the
    /// Web Push / UnifiedPush endpoint URL. A credential: send it only
    /// to the app server.
    pub token: String,
    /// APNs only.
    pub environment: Option<PushEnvironment>,
    /// Web Push and UnifiedPush.
    pub keys: Option<PushKeys>,
    /// UnifiedPush: the distributor's package name.
    pub distributor: Option<String>,
    /// UnifiedPush: the endpoint comes from a fallback distributor and
    /// will change once the primary one is back.
    pub temporary: bool,
    /// When this token was received, Unix-epoch milliseconds.
    pub registered_ms: i64,
}

/// A change of registration.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PushRegistrationEvent {
    /// A new or rotated token: send it to the server.
    Changed(PushRegistration),
    /// The provider dropped the registration (distributor uninstalled,
    /// subscription expired): register again.
    Removed(PushProvider),
    /// A registration attempt or a renewal failed.
    Failed(PushFailure),
}

/// A failed registration.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PushFailure {
    /// Which provider, when known.
    pub provider: Option<PushProvider>,
    /// What went wrong.
    pub error: PushError,
}

/// Lock-screen visibility of a pushed notification.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PushVisibility {
    /// Everything.
    Public,
    /// That there is a notification, not its content.
    #[default]
    Private,
    /// Nothing.
    Secret,
}

/// The visible part of a pushed message.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PushAlert {
    /// Title.
    pub title: String,
    /// Subtitle.
    pub subtitle: Option<String>,
    /// Body.
    pub body: Option<String>,
    /// Channel id.
    pub channel: Option<String>,
    /// Group id.
    pub group: Option<String>,
    /// Deep link opened on tap.
    pub url: Option<String>,
    /// Lock-screen visibility.
    pub visibility: PushVisibility,
    /// No sound.
    pub silent: bool,
}

/// One app data entry of a message.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PushEntry {
    /// Key (never starting with `istmo.`).
    pub key: String,
    /// Value.
    pub value: String,
}

/// A received message.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PushMessage {
    /// Which provider delivered it.
    pub provider: PushProvider,
    /// The notification id (with an alert, or when the sender set one).
    pub notification_id: Option<String>,
    /// The visible part; `None` for a data message.
    pub alert: Option<PushAlert>,
    /// The plugin (or the system, on Apple) showed it.
    pub shown: bool,
    /// User data (handed back again on tap).
    pub user_data: Option<String>,
    /// App data.
    pub data: Vec<PushEntry>,
    /// Received while the app was not running; replayed now.
    pub while_closed: bool,
    /// When it was received, Unix-epoch milliseconds.
    pub received_ms: i64,
}

impl PushMessage {
    /// The value of app data `key`.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.data
            .iter()
            .find(|e| e.key == key)
            .map(|e| e.value.as_str())
    }
}

/// Whether a provider can be used here.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PushAvailability {
    /// Ready to register.
    Available,
    /// Not compiled in (its cargo feature is off).
    NotCompiled,
    /// FCM: Google Play services are missing or too old.
    ServicesMissing,
    /// UnifiedPush: no distributor app is installed.
    NoDistributor,
    /// Build configuration missing (Firebase values, `aps-environment`
    /// entitlement, service worker).
    NotConfigured,
    /// The platform has no such provider.
    Unsupported,
}

/// One provider's availability.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PushProviderStatus {
    /// Which provider.
    pub provider: PushProvider,
    /// Whether it can be used.
    pub availability: PushAvailability,
}

/// What the running backend can do.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct PushCapabilities {
    /// Backend name: `android`, `ios`, `web`, `unavailable`, ...
    pub backend: String,
    /// Providers this backend knows, in its default order.
    pub providers: Vec<PushProviderStatus>,
    /// Shown messages arrive while the app is closed.
    pub background_delivery: bool,
    /// Android: the UnifiedPush distributors installed (package names);
    /// empty means the user has none (see [`super::KNOWN_DISTRIBUTORS`]).
    pub distributors: Vec<String>,
}

impl PushCapabilities {
    /// The first available provider.
    #[must_use]
    pub fn first_available(&self) -> Option<PushProvider> {
        self.providers
            .iter()
            .find(|p| p.availability == PushAvailability::Available)
            .map(|p| p.provider)
    }
}

/// Why push is unavailable.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PushUnavailable {
    /// Desktop apps have no OS push service to register with: they
    /// receive while running, over the app's own connection.
    Desktop,
    /// No provider of the request is compiled in.
    NoProviderCompiled,
    /// FCM: Google Play services are missing or too old.
    ServicesMissing,
    /// UnifiedPush: no distributor app is installed.
    NoDistributor,
    /// The browser has no Push API (or the page is not a secure context).
    BrowserUnsupported,
    /// No active service worker to receive pushes.
    NoServiceWorker,
}

/// Why a push call failed.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PushError {
    /// Push does not work here.
    Unavailable(PushUnavailable),
    /// The user refused notifications (web: subscribing needs the
    /// permission).
    PermissionDenied,
    /// Build configuration missing; carries what (`aps-environment`,
    /// `firebase values`, `vapid_key`).
    NotConfigured(String),
    /// UnifiedPush: the distributor needs the user to act first.
    ActionRequired,
    /// A field is malformed.
    Invalid(InvalidField),
    /// The provider failed (network, service error); retry later.
    Platform(PlatformError),
}

impl std::fmt::Display for PushUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Desktop => {
                "desktop apps have no OS push service; receive over the app's own connection"
            }
            Self::NoProviderCompiled => "no requested push provider is compiled in",
            Self::ServicesMissing => "Google Play services are missing or too old",
            Self::NoDistributor => "no UnifiedPush distributor is installed",
            Self::BrowserUnsupported => "this browser has no Push API",
            Self::NoServiceWorker => "no active service worker",
        })
    }
}

impl std::fmt::Display for PushError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(why) => write!(f, "push unavailable: {why}"),
            Self::PermissionDenied => f.write_str("notification permission denied"),
            Self::NotConfigured(what) => write!(f, "push not configured: {what}"),
            Self::ActionRequired => f.write_str("the push distributor needs the user to act"),
            Self::Invalid(field) => field.fmt(f),
            Self::Platform(err) => write!(f, "push provider error: {err}"),
        }
    }
}

impl std::error::Error for PushError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Invalid(field) => Some(field),
            Self::Platform(err) => Some(err),
            _ => None,
        }
    }
}

/// Recover the typed error from a failed client call.
impl From<istmo_core::IstmoError> for PushError {
    fn from(err: istmo_core::IstmoError) -> Self {
        match err {
            istmo_core::IstmoError::PluginError { bytes } => {
                istmo_core::codec::decode::<Self>(&bytes).map_or_else(
                    |e| {
                        Self::Platform(PlatformError::message(format!(
                            "decode plugin error payload: {e}"
                        )))
                    },
                    |(err, _)| err,
                )
            }
            other => Self::Platform(PlatformError::message(other.to_string())),
        }
    }
}
