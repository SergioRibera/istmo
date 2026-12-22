//! [`DesktopSecureStorage`]: the Secret Service on Linux, the
//! data-protection keychain on macOS, DPAPI-encrypted files on Windows.

use crate::{
    Namespace, SecretKey, SecretValue, SecureStorage, SecureStorageError, StorageAvailability,
    validate,
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "linux")]
use linux::Store;
#[cfg(target_os = "macos")]
use macos::Store;
#[cfg(target_os = "windows")]
use windows::Store;

/// Desktop backend.
///
/// * Linux — items of the Secret Service's default collection over the
///   session bus, with the attributes `xdg:schema =
///   dev.istmo.secure_storage`, `app`, `namespace` and `key`. `app` is
///   istmo's app id (the last component of
///   [`istmo_core::path::data_dir`]) unless
///   [`with_app_id`](Self::with_app_id) sets one. A locked collection is
///   [`SecureStorageError::Locked`]: no unlock prompt is shown. No
///   Secret Service on the bus, or no default collection, is
///   [`SecureStorageError::Unavailable`].
/// * macOS — generic-password items of the data-protection keychain,
///   service `dev.istmo.secure_storage.<namespace>`, account `<key>`,
///   `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`. The process
///   needs a keychain access group in its signed entitlements (Apple
///   TN3137); without one every call is
///   [`SecureStorageError::Unavailable`]. The legacy file-based keychain
///   is not used: its access lists prompt the user.
/// * Windows — one file per value under
///   `<istmo data_local_dir>\istmo-secure-storage\`, encrypted with
///   `CryptProtectData` for the signed-in user (no UI allowed), with the
///   namespace and key as entropy so a file renamed to another key does
///   not decrypt.
#[derive(Debug, Clone, Default)]
pub struct DesktopSecureStorage {
    store: Store,
}

impl DesktopSecureStorage {
    /// Linux: tag items with `app_id` instead of istmo's app id (two apps
    /// sharing secrets, tests). Ignored on macOS and Windows, where the
    /// keychain access group and the data directory already separate
    /// apps.
    #[cfg(target_os = "linux")]
    #[must_use]
    pub fn with_app_id(self, app_id: impl Into<String>) -> Self {
        Self {
            store: Store::for_app(app_id.into()),
        }
    }

    /// Linux: tag items with `app_id` instead of istmo's app id (two apps
    /// sharing secrets, tests). Ignored on macOS and Windows, where the
    /// keychain access group and the data directory already separate
    /// apps.
    #[cfg(not(target_os = "linux"))]
    #[must_use]
    #[allow(
        clippy::needless_pass_by_value,
        reason = "only Linux uses the id; the signature is the same everywhere"
    )]
    pub fn with_app_id(self, _app_id: impl Into<String>) -> Self {
        self
    }
}

impl SecureStorage for DesktopSecureStorage {
    async fn availability(&self) -> StorageAvailability {
        self.store.availability().await
    }

    async fn get(
        &self,
        namespace: Namespace,
        key: SecretKey,
    ) -> Result<Option<SecretValue>, SecureStorageError> {
        validate(&namespace, Some(&key), None)?;
        let bytes = self.store.get(&namespace, &key).await?;
        bytes.map(SecretValue::new).transpose()
    }

    async fn set(
        &self,
        namespace: Namespace,
        key: SecretKey,
        value: SecretValue,
    ) -> Result<(), SecureStorageError> {
        validate(&namespace, Some(&key), Some(&value))?;
        self.store.set(&namespace, &key, value.as_bytes()).await
    }

    async fn delete(&self, namespace: Namespace, key: SecretKey) -> Result<(), SecureStorageError> {
        validate(&namespace, Some(&key), None)?;
        self.store.delete(&namespace, &key).await
    }

    async fn clear(&self, namespace: Namespace) -> Result<(), SecureStorageError> {
        validate(&namespace, None, None)?;
        self.store.clear(&namespace).await
    }
}
