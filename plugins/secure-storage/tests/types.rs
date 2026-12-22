use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use istmo_secure_storage::{
    MAX_NAME_LEN, MAX_VALUE_BYTES, Namespace, SecretKey, SecretValue, SecureStorage,
    SecureStorageClient, SecureStorageError, SecureStorageHost, StorageAvailability,
    UnavailableSecureStorage, is_valid_name,
};

#[test]
fn names_follow_one_rule() {
    for good in [
        "a",
        "account-1",
        "google.refresh_token",
        "A.b_C-9",
        &"x".repeat(MAX_NAME_LEN),
    ] {
        assert!(is_valid_name(good), "{good}");
        assert!(Namespace::new(good).is_ok());
        assert!(SecretKey::new(good).is_ok());
    }
    for bad in [
        "",
        ".hidden",
        "..",
        "a/b",
        "a:b",
        "a b",
        "ñ",
        &"x".repeat(MAX_NAME_LEN + 1),
    ] {
        assert!(!is_valid_name(bad), "{bad}");
        assert_eq!(
            Namespace::new(bad),
            Err(SecureStorageError::InvalidNamespace)
        );
        assert_eq!(SecretKey::new(bad), Err(SecureStorageError::InvalidKey));
    }
}

#[test]
fn values_are_capped() {
    assert!(SecretValue::new(vec![0; MAX_VALUE_BYTES]).is_ok());
    assert!(SecretValue::new(Vec::new()).is_ok());
    assert_eq!(
        SecretValue::new(vec![0; MAX_VALUE_BYTES + 1]),
        Err(SecureStorageError::ValueTooLarge)
    );
}

#[test]
fn debug_hides_the_value() {
    let value = SecretValue::new(b"hunter2".to_vec()).unwrap();
    let shown = format!("{value:?}");
    assert!(!shown.contains("104"), "{shown}");
    assert!(shown.contains("<redacted>"), "{shown}");
}

#[test]
fn wire_skips_validation_and_hosts_catch_it() {
    let value = SecretValue::new(b"x".to_vec()).unwrap();
    let bytes = istmo_core::codec::encode(&value).expect("encode");
    let (decoded, _) = istmo_core::codec::decode::<SecretValue>(&bytes).expect("decode");
    assert_eq!(decoded, value);

    // A namespace written by hand on the wire decodes, but is invalid.
    let raw = istmo_core::codec::encode(&String::from("../x")).expect("encode");
    let (namespace, _) = istmo_core::codec::decode::<Namespace>(&raw).expect("decode");
    assert!(!namespace.is_valid());
    assert_eq!(
        istmo_secure_storage::validate(&namespace, None, None),
        Err(SecureStorageError::InvalidNamespace)
    );
}

#[test]
fn plugin_error_payload_decodes_to_typed_error() {
    for err in [
        SecureStorageError::Unavailable("x".into()),
        SecureStorageError::Locked,
        SecureStorageError::InvalidNamespace,
        SecureStorageError::InvalidKey,
        SecureStorageError::ValueTooLarge,
        SecureStorageError::Corrupted,
        SecureStorageError::Backend("y".into()),
    ] {
        let bytes = istmo_core::codec::encode(&err).expect("encode");
        let decoded = SecureStorageError::from(istmo_core::IstmoError::PluginError { bytes });
        assert_eq!(decoded, err);
    }
}

/// Values by `(namespace, key)`.
type Values = HashMap<(String, String), Vec<u8>>;

/// An in-memory store, like a native host would see the calls.
#[derive(Default, Clone)]
struct Memory(Arc<Mutex<Values>>);

impl SecureStorage for Memory {
    async fn availability(&self) -> StorageAvailability {
        StorageAvailability::Available
    }

    async fn get(
        &self,
        namespace: Namespace,
        key: SecretKey,
    ) -> Result<Option<SecretValue>, SecureStorageError> {
        let map = self.0.lock().unwrap();
        map.get(&(namespace.to_string(), key.to_string()))
            .map(|bytes| SecretValue::new(bytes.clone()))
            .transpose()
    }

    async fn set(
        &self,
        namespace: Namespace,
        key: SecretKey,
        value: SecretValue,
    ) -> Result<(), SecureStorageError> {
        self.0
            .lock()
            .unwrap()
            .insert((namespace.to_string(), key.to_string()), value.into_bytes());
        Ok(())
    }

    async fn delete(&self, namespace: Namespace, key: SecretKey) -> Result<(), SecureStorageError> {
        self.0
            .lock()
            .unwrap()
            .remove(&(namespace.to_string(), key.to_string()));
        Ok(())
    }

    async fn clear(&self, namespace: Namespace) -> Result<(), SecureStorageError> {
        self.0
            .lock()
            .unwrap()
            .retain(|(ns, _), _| *ns != namespace.as_str());
        Ok(())
    }
}

#[test]
fn client_calls_reach_the_backend_through_the_runtime() {
    let rt = istmo_core::Runtime::mock().runtime;
    rt.register_host(SecureStorageHost::new(Memory::default()));
    let client = SecureStorageClient::from_runtime(&rt).expect("client");
    let account = Namespace::new("account-1").unwrap();
    let other = Namespace::new("account-2").unwrap();
    let token = SecretKey::new("refresh_token").unwrap();

    assert_eq!(
        pollster::block_on(client.load(&account, &token)).unwrap(),
        None
    );
    pollster::block_on(client.store(&account, &token, b"t1".to_vec())).unwrap();
    pollster::block_on(client.store(&other, &token, b"t2".to_vec())).unwrap();
    assert_eq!(
        pollster::block_on(client.load(&account, &token)).unwrap(),
        Some(b"t1".to_vec())
    );
    pollster::block_on(client.clear(account.clone())).unwrap();
    assert_eq!(
        pollster::block_on(client.load(&account, &token)).unwrap(),
        None
    );
    assert_eq!(
        pollster::block_on(client.load(&other, &token)).unwrap(),
        Some(b"t2".to_vec())
    );
    pollster::block_on(client.remove(&other, &token)).unwrap();
    assert_eq!(
        pollster::block_on(client.load(&other, &token)).unwrap(),
        None
    );
    assert_eq!(
        pollster::block_on(client.store(&other, &token, vec![0; MAX_VALUE_BYTES + 1])),
        Err(SecureStorageError::ValueTooLarge)
    );
}

#[test]
fn unavailable_backend_refuses_with_a_typed_error() {
    let rt = istmo_core::Runtime::mock().runtime;
    rt.register_host(SecureStorageHost::new(UnavailableSecureStorage));
    let client = SecureStorageClient::from_runtime(&rt).expect("client");
    let ns = Namespace::new("a").unwrap();
    let key = SecretKey::new("b").unwrap();
    assert!(matches!(
        pollster::block_on(client.load(&ns, &key)),
        Err(SecureStorageError::Unavailable(_))
    ));
    assert!(matches!(
        pollster::block_on(client.availability()).unwrap(),
        StorageAvailability::Unavailable(_)
    ));
}
