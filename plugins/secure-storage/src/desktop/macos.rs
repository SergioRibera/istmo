//! Generic-password items of the data-protection keychain.
#![allow(
    unsafe_code,
    reason = "Security.framework `SecItem*` calls and its `kSec*` statics"
)]
#![allow(
    clippy::unused_async,
    reason = "the store's methods are async on every platform; the Linux one awaits D-Bus"
)]

use std::ptr;

use core_foundation::base::{CFType, OSStatus, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::{CFString, CFStringRef};
use security_framework_sys::access_control::kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly;
use security_framework_sys::base::{errSecDuplicateItem, errSecItemNotFound, errSecSuccess};
use security_framework_sys::item::{
    kSecAttrAccount, kSecAttrService, kSecClass, kSecClassGenericPassword, kSecReturnData,
    kSecUseDataProtectionKeychain, kSecValueData,
};
use security_framework_sys::keychain_item::{
    SecItemAdd, SecItemCopyMatching, SecItemDelete, SecItemUpdate,
};

use crate::{Namespace, SecretKey, SecureStorageError, StorageAvailability};

// `security-framework-sys` exports the accessibility values but not the
// key they go under (`extern CFStringRef const kSecAttrAccessible;`,
// macOS 10.9+).
#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecAttrAccessible: CFStringRef;
}

/// `kSecAttrService` prefix; the namespace follows.
const SERVICE_PREFIX: &str = "dev.istmo.secure_storage.";
/// Service of the availability probe (looked up, never written).
const PROBE_SERVICE: &str = "dev.istmo.secure_storage-probe";
/// `OSStatus` values missing from `security-framework-sys`
/// (`<Security/SecBase.h>`).
const ERR_SEC_INTERACTION_NOT_ALLOWED: OSStatus = -25308;
const ERR_SEC_SUCCESS: OSStatus = errSecSuccess;
const ERR_SEC_MISSING_ENTITLEMENT: OSStatus = -34018;

/// Stateless: every call builds its query.
#[derive(Debug, Clone, Default)]
pub(super) struct Store;

impl Store {
    pub(super) async fn availability(&self) -> StorageAvailability {
        match Query::service(PROBE_SERVICE).copy_data() {
            Ok(_) => StorageAvailability::Available,
            Err(SecureStorageError::Locked) => StorageAvailability::Locked,
            Err(SecureStorageError::Unavailable(why)) => StorageAvailability::Unavailable(why),
            Err(other) => StorageAvailability::Unavailable(other.to_string()),
        }
    }

    pub(super) async fn get(
        &self,
        namespace: &Namespace,
        key: &SecretKey,
    ) -> Result<Option<Vec<u8>>, SecureStorageError> {
        Query::item(namespace, key).copy_data()
    }

    pub(super) async fn set(
        &self,
        namespace: &Namespace,
        key: &SecretKey,
        value: &[u8],
    ) -> Result<(), SecureStorageError> {
        Query::item(namespace, key).upsert(value)
    }

    pub(super) async fn delete(
        &self,
        namespace: &Namespace,
        key: &SecretKey,
    ) -> Result<(), SecureStorageError> {
        Query::item(namespace, key).delete()
    }

    pub(super) async fn clear(&self, namespace: &Namespace) -> Result<(), SecureStorageError> {
        Query::service(&service_name(namespace)).delete()
    }
}

fn service_name(namespace: &Namespace) -> String {
    format!("{SERVICE_PREFIX}{namespace}")
}

/// A `kSec*` key or value, retained.
///
/// Only ever called with a value just read from one of
/// Security.framework's exported `CFStringRef` statics.
fn constant(value: CFStringRef) -> CFString {
    // SAFETY: `value` is an immutable, never-freed Security.framework
    // constant (see above); the get rule retains it.
    unsafe { CFString::wrap_under_get_rule(value) }
}

/// A keychain query dictionary under construction.
struct Query(Vec<(CFString, CFType)>);

impl Query {
    /// Every item of `service` in the data-protection keychain.
    fn service(service: &str) -> Self {
        // SAFETY: reading an immutable Security.framework static.
        let class = constant(unsafe { kSecClassGenericPassword });
        // SAFETY: as above.
        let query = Self(Vec::new()).with(unsafe { kSecClass }, class);
        // SAFETY: as above.
        let query = query.with(unsafe { kSecAttrService }, CFString::new(service));
        // SAFETY: as above.
        query.with(
            unsafe { kSecUseDataProtectionKeychain },
            CFBoolean::true_value(),
        )
    }

    fn item(namespace: &Namespace, key: &SecretKey) -> Self {
        // SAFETY: reading an immutable Security.framework static.
        Self::service(&service_name(namespace))
            .with(unsafe { kSecAttrAccount }, CFString::new(key.as_str()))
    }

    /// Add `key` (a value read from a `kSec*` static) set to `value`.
    fn with(mut self, key: CFStringRef, value: impl TCFType) -> Self {
        self.0.push((constant(key), value.into_CFType()));
        self
    }

    fn dictionary(&self) -> CFDictionary<CFString, CFType> {
        CFDictionary::from_CFType_pairs(&self.0)
    }

    /// Replace the item's data in place, or add it.
    fn upsert(&self, value: &[u8]) -> Result<(), SecureStorageError> {
        let status = self.update(value);
        if status != errSecItemNotFound {
            return Status(status).into_result();
        }
        // SAFETY: reading an immutable Security.framework static.
        let accessible = constant(unsafe { kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly });
        // SAFETY: as above.
        let add = Self(self.0.clone()).with(unsafe { kSecValueData }, CFData::from_buffer(value));
        // SAFETY: as above.
        let add = add.with(unsafe { kSecAttrAccessible }, accessible);
        // SAFETY: the dictionary is a valid add query; no result is
        // requested.
        let status = unsafe { SecItemAdd(add.dictionary().as_concrete_TypeRef(), ptr::null_mut()) };
        if status == errSecDuplicateItem {
            // Added by another thread between the update and the add.
            return Status(self.update(value)).into_result();
        }
        Status(status).into_result()
    }

    fn update(&self, value: &[u8]) -> OSStatus {
        // SAFETY: reading an immutable Security.framework static.
        let changes = Self(Vec::new()).with(unsafe { kSecValueData }, CFData::from_buffer(value));
        // SAFETY: both dictionaries are valid; `changes` only holds an
        // updatable attribute.
        unsafe {
            SecItemUpdate(
                self.dictionary().as_concrete_TypeRef(),
                changes.dictionary().as_concrete_TypeRef(),
            )
        }
    }

    /// Delete every matching item; nothing to delete is success.
    fn delete(&self) -> Result<(), SecureStorageError> {
        // SAFETY: the dictionary is a valid query.
        let status = unsafe { SecItemDelete(self.dictionary().as_concrete_TypeRef()) };
        if status == errSecItemNotFound {
            return Ok(());
        }
        Status(status).into_result()
    }

    /// The matching item's data, or `None`.
    fn copy_data(self) -> Result<Option<Vec<u8>>, SecureStorageError> {
        // SAFETY: reading an immutable Security.framework static.
        let query = self.with(unsafe { kSecReturnData }, CFBoolean::true_value());
        let mut result = ptr::null();
        // SAFETY: the query asks for `kSecReturnData`, so on success
        // `result` holds a +1 `CFData` taken over below.
        let status = unsafe {
            SecItemCopyMatching(query.dictionary().as_concrete_TypeRef(), &raw mut result)
        };
        if status == errSecItemNotFound {
            return Ok(None);
        }
        Status(status).into_result()?;
        if result.is_null() {
            return Err(SecureStorageError::Backend(
                "keychain returned no data".to_owned(),
            ));
        }
        // SAFETY: a non-null result of a `kSecReturnData` query is an
        // owned `CFData`.
        let data = unsafe { CFData::wrap_under_create_rule(result.cast()) };
        Ok(Some(data.bytes().to_vec()))
    }
}

/// `OSStatus` of a `SecItem*` call.
#[derive(Debug, Clone, Copy)]
struct Status(OSStatus);

impl Status {
    fn into_result(self) -> Result<(), SecureStorageError> {
        match self.0 {
            ERR_SEC_SUCCESS => Ok(()),
            ERR_SEC_INTERACTION_NOT_ALLOWED => Err(SecureStorageError::Locked),
            ERR_SEC_MISSING_ENTITLEMENT => Err(SecureStorageError::Unavailable(
                "the data-protection keychain needs a signed app with a keychain access group \
                 in its entitlements"
                    .to_owned(),
            )),
            other => Err(SecureStorageError::Backend(format!(
                "keychain OSStatus {other}"
            ))),
        }
    }
}
