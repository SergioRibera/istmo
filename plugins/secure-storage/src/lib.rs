//! Small secrets at rest for [`istmo`](https://docs.rs/istmo): tokens,
//! keys and passwords an app reads back without asking the user.
//!
//! [`SecureStorage`] keeps byte values under a [`Namespace`] and a
//! [`SecretKey`] in the platform's secret store, readable by this app
//! only and never copied to backups or other devices:
//!
//! * Android — an AES-256-GCM key in the Android Keystore encrypts each
//!   value into a file under `Context.getNoBackupFilesDir()`.
//! * iOS — generic-password keychain items,
//!   `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`.
//! * macOS — [`DesktopSecureStorage`]: the same items in the
//!   data-protection keychain. It needs a signed app whose entitlements
//!   (authorised by a provisioning profile) name a keychain access group;
//!   other builds get [`SecureStorageError::Unavailable`].
//! * Windows — [`DesktopSecureStorage`]: values encrypted with DPAPI for
//!   the signed-in user, in files under istmo's local (non-roaming) data
//!   directory.
//! * Linux — [`DesktopSecureStorage`]: items of the Secret Service
//!   (`org.freedesktop.secrets`: GNOME Keyring, `KWallet`, `KeePassXC`) in
//!   its default collection.
//! * The web — [`UnavailableSecureStorage`].
//!
//! No call shows UI. A store that cannot be read without the user (the
//! device not unlocked since boot, a locked keyring) answers
//! [`SecureStorageError::Locked`]; values that need user presence on
//! every read belong in `istmo-biometric`'s vault.
//!
//! Values are at most [`MAX_VALUE_BYTES`]; their `Debug` output is
//! redacted and the plugin never logs them.
//!
//! The generated `IstmoPluginRegistry` registers both mobile backends;
//! desktop and web apps register [`DesktopSecureStorage`] or
//! [`UnavailableSecureStorage`] themselves.

#![doc(html_root_url = "https://docs.rs/istmo-secure-storage")]

use std::fmt;

use istmo_macros::{message, plugin};

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod desktop;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use desktop::DesktopSecureStorage;

/// Wire identifier for the secure storage plugin.
pub const SECURE_STORAGE_PLUGIN_ID: &str = "istmo.secure_storage";

/// Longest [`Namespace`] and [`SecretKey`], in bytes.
pub const MAX_NAME_LEN: usize = 64;

/// Largest value [`SecureStorage::set`] accepts, in bytes.
pub const MAX_VALUE_BYTES: usize = 16 * 1024;

/// Whether `name` is a valid [`Namespace`] or [`SecretKey`]: 1 to
/// [`MAX_NAME_LEN`] ASCII letters, digits, `.`, `_` and `-`, not starting
/// with `.`. The native backends apply the same rule.
#[must_use]
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// A group of secrets that [`SecureStorage::clear`] removes together,
/// such as one signed-in account. See [`is_valid_name`] for the rule.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Namespace {
    value: String,
}

impl Namespace {
    /// The namespace `name`.
    ///
    /// # Errors
    ///
    /// [`SecureStorageError::InvalidNamespace`] when `name` breaks
    /// [`is_valid_name`].
    pub fn new(name: impl Into<String>) -> Result<Self, SecureStorageError> {
        let value = name.into();
        if is_valid_name(&value) {
            Ok(Self { value })
        } else {
            Err(SecureStorageError::InvalidNamespace)
        }
    }

    /// The name, as given.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.value
    }

    /// Whether the name still follows [`is_valid_name`]: a value decoded
    /// from the wire skipped [`new`](Self::new).
    #[must_use]
    pub fn is_valid(&self) -> bool {
        is_valid_name(&self.value)
    }
}

impl fmt::Display for Namespace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.value)
    }
}

/// The name of one secret inside a [`Namespace`]. See [`is_valid_name`]
/// for the rule.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SecretKey {
    value: String,
}

impl SecretKey {
    /// The key `name`.
    ///
    /// # Errors
    ///
    /// [`SecureStorageError::InvalidKey`] when `name` breaks
    /// [`is_valid_name`].
    pub fn new(name: impl Into<String>) -> Result<Self, SecureStorageError> {
        let value = name.into();
        if is_valid_name(&value) {
            Ok(Self { value })
        } else {
            Err(SecureStorageError::InvalidKey)
        }
    }

    /// The name, as given.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.value
    }

    /// Whether the name still follows [`is_valid_name`]: a value decoded
    /// from the wire skipped [`new`](Self::new).
    #[must_use]
    pub fn is_valid(&self) -> bool {
        is_valid_name(&self.value)
    }
}

impl fmt::Display for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.value)
    }
}

/// The bytes of one secret. Its `Debug` output hides them.
#[message(crate = "::istmo_core")]
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SecretValue {
    #[redact]
    bytes: Vec<u8>,
}

impl SecretValue {
    /// A value holding `bytes`.
    ///
    /// # Errors
    ///
    /// [`SecureStorageError::ValueTooLarge`] above [`MAX_VALUE_BYTES`].
    pub fn new(bytes: impl Into<Vec<u8>>) -> Result<Self, SecureStorageError> {
        let bytes = bytes.into();
        if bytes.len() <= MAX_VALUE_BYTES {
            Ok(Self { bytes })
        } else {
            Err(SecureStorageError::ValueTooLarge)
        }
    }

    /// The secret bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The secret bytes, taken out.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    /// Whether the value fits [`MAX_VALUE_BYTES`]: a value decoded from
    /// the wire skipped [`new`](Self::new).
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        self.bytes.len() <= MAX_VALUE_BYTES
    }
}

/// Whether the store can be used right now.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum StorageAvailability {
    /// Reads and writes work without the user.
    Available,
    /// The store exists but needs the user first: the device has not been
    /// unlocked since it started, or the keyring is locked.
    Locked,
    /// There is no store this app can use, with the reason.
    Unavailable(String),
}

/// Why a secure storage call failed.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SecureStorageError {
    /// No store this app can use (no Secret Service, a macOS build without
    /// a keychain access group, the web), with the reason.
    Unavailable(String),
    /// The store needs the user to unlock it first, and this plugin never
    /// asks. Retry after the user unlocks the device or keyring.
    Locked,
    /// The namespace breaks [`is_valid_name`].
    InvalidNamespace,
    /// The key breaks [`is_valid_name`].
    InvalidKey,
    /// The value is larger than [`MAX_VALUE_BYTES`].
    ValueTooLarge,
    /// The stored value cannot be decrypted any more (Android: the
    /// Keystore key was lost or changed). Delete it and store it again.
    Corrupted,
    /// A platform failure, with its message (never the value).
    Backend(String),
}

impl fmt::Display for SecureStorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(why) => write!(f, "no secure storage available: {why}"),
            Self::Locked => f.write_str("secure storage is locked until the user unlocks it"),
            Self::InvalidNamespace => f.write_str("invalid secure storage namespace"),
            Self::InvalidKey => f.write_str("invalid secure storage key"),
            Self::ValueTooLarge => write!(f, "secret larger than {MAX_VALUE_BYTES} bytes"),
            Self::Corrupted => f.write_str("stored secret cannot be decrypted"),
            Self::Backend(msg) => write!(f, "secure storage backend error: {msg}"),
        }
    }
}

impl std::error::Error for SecureStorageError {}

/// Recover the typed error from a failed [`SecureStorageClient`] call.
impl From<istmo_core::IstmoError> for SecureStorageError {
    fn from(err: istmo_core::IstmoError) -> Self {
        match err {
            istmo_core::IstmoError::PluginError { bytes } => {
                istmo_core::codec::decode::<Self>(&bytes).map_or_else(
                    |e| Self::Backend(format!("decode plugin error payload: {e}")),
                    |(err, _)| err,
                )
            }
            other => Self::Backend(other.to_string()),
        }
    }
}

/// Check what a host received from the wire, which skipped the
/// validating constructors.
///
/// # Errors
///
/// The error matching the first invalid argument.
pub fn validate(
    namespace: &Namespace,
    key: Option<&SecretKey>,
    value: Option<&SecretValue>,
) -> Result<(), SecureStorageError> {
    if !namespace.is_valid() {
        return Err(SecureStorageError::InvalidNamespace);
    }
    if key.is_some_and(|key| !key.is_valid()) {
        return Err(SecureStorageError::InvalidKey);
    }
    if value.is_some_and(|value| !value.is_valid()) {
        return Err(SecureStorageError::ValueTooLarge);
    }
    Ok(())
}

/// The plugin trait.
#[plugin(name = "istmo.secure_storage", crate = "::istmo_core")]
pub trait SecureStorage {
    /// Whether the store can be used now. Never shows UI.
    #[istmo_macros::blocking]
    async fn availability(&self) -> StorageAvailability;

    /// The value stored under `namespace` / `key`, or `None`.
    #[istmo_macros::blocking]
    async fn get(
        &self,
        namespace: Namespace,
        key: SecretKey,
    ) -> Result<Option<SecretValue>, SecureStorageError>;

    /// Store `value` under `namespace` / `key`, replacing what was there.
    #[istmo_macros::blocking]
    async fn set(
        &self,
        namespace: Namespace,
        key: SecretKey,
        value: SecretValue,
    ) -> Result<(), SecureStorageError>;

    /// Remove the value under `namespace` / `key`. Removing a value that
    /// does not exist succeeds.
    #[istmo_macros::blocking]
    async fn delete(&self, namespace: Namespace, key: SecretKey) -> Result<(), SecureStorageError>;

    /// Remove every value of `namespace`.
    #[istmo_macros::blocking]
    async fn clear(&self, namespace: Namespace) -> Result<(), SecureStorageError>;
}

impl SecureStorageClient {
    /// [`get`](Self::get) with the typed error, returning the bytes.
    ///
    /// # Errors
    ///
    /// The [`SecureStorageError`] the backend answered.
    pub async fn load(
        &self,
        namespace: &Namespace,
        key: &SecretKey,
    ) -> Result<Option<Vec<u8>>, SecureStorageError> {
        let value = self.get(namespace.clone(), key.clone()).await?;
        Ok(value.map(SecretValue::into_bytes))
    }

    /// [`set`](Self::set) with the typed error, checking the size first.
    ///
    /// # Errors
    ///
    /// [`SecureStorageError::ValueTooLarge`], or what the backend answered.
    pub async fn store(
        &self,
        namespace: &Namespace,
        key: &SecretKey,
        value: impl Into<Vec<u8>>,
    ) -> Result<(), SecureStorageError> {
        let value = SecretValue::new(value)?;
        self.set(namespace.clone(), key.clone(), value)
            .await
            .map_err(SecureStorageError::from)
    }

    /// [`delete`](Self::delete) with the typed error.
    ///
    /// # Errors
    ///
    /// The [`SecureStorageError`] the backend answered.
    pub async fn remove(
        &self,
        namespace: &Namespace,
        key: &SecretKey,
    ) -> Result<(), SecureStorageError> {
        self.delete(namespace.clone(), key.clone())
            .await
            .map_err(SecureStorageError::from)
    }
}

/// Backend for targets without a secret store (the web): reports the
/// store unavailable and refuses every call.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableSecureStorage;

const NO_STORE: &str = "no secure storage on this target";

impl SecureStorage for UnavailableSecureStorage {
    async fn availability(&self) -> StorageAvailability {
        StorageAvailability::Unavailable(NO_STORE.to_owned())
    }

    async fn get(
        &self,
        _namespace: Namespace,
        _key: SecretKey,
    ) -> Result<Option<SecretValue>, SecureStorageError> {
        Err(SecureStorageError::Unavailable(NO_STORE.to_owned()))
    }

    async fn set(
        &self,
        _namespace: Namespace,
        _key: SecretKey,
        _value: SecretValue,
    ) -> Result<(), SecureStorageError> {
        Err(SecureStorageError::Unavailable(NO_STORE.to_owned()))
    }

    async fn delete(
        &self,
        _namespace: Namespace,
        _key: SecretKey,
    ) -> Result<(), SecureStorageError> {
        Err(SecureStorageError::Unavailable(NO_STORE.to_owned()))
    }

    async fn clear(&self, _namespace: Namespace) -> Result<(), SecureStorageError> {
        Err(SecureStorageError::Unavailable(NO_STORE.to_owned()))
    }
}
