//! Secret Service client (`org.freedesktop.secrets` on the session bus).
//!
//! Secrets travel with the `plain` algorithm, like `secret-tool` does by
//! default; the session bus is private to the user's session. Prompts
//! the service asks for are dismissed, never shown: a locked collection
//! or item is [`SecureStorageError::Locked`].

use std::collections::HashMap;

use zbus::Connection;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use crate::{Namespace, SecretKey, SecureStorageError, StorageAvailability};

/// `xdg:schema` attribute of every item.
const SCHEMA: &str = "dev.istmo.secure_storage";
/// Path the Secret Service returns for "no prompt" / "no object".
const NONE_PATH: &str = "/";
/// D-Bus errors meaning nobody provides the Secret Service.
const NO_SERVICE_ERRORS: &[&str] = &[
    "org.freedesktop.DBus.Error.ServiceUnknown",
    "org.freedesktop.DBus.Error.NameHasNoOwner",
];
const SPAWN_ERRORS: &str = "org.freedesktop.DBus.Error.Spawn.";
const IS_LOCKED_ERROR: &str = "org.freedesktop.Secret.Error.IsLocked";

/// `(session, parameters, value, content_type)` — the spec's `Secret`
/// struct, signature `(oayays)`.
type SecretStruct = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

#[zbus::proxy(
    interface = "org.freedesktop.Secret.Service",
    default_service = "org.freedesktop.secrets",
    default_path = "/org/freedesktop/secrets",
    gen_blocking = false
)]
trait Service {
    fn open_session(
        &self,
        algorithm: &str,
        input: &Value<'_>,
    ) -> zbus::Result<(OwnedValue, OwnedObjectPath)>;

    fn search_items(
        &self,
        attributes: HashMap<&str, &str>,
    ) -> zbus::Result<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>)>;

    fn read_alias(&self, name: &str) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "org.freedesktop.Secret.Collection",
    default_service = "org.freedesktop.secrets",
    gen_blocking = false
)]
trait Collection {
    fn create_item(
        &self,
        properties: HashMap<&str, Value<'_>>,
        secret: &(ObjectPath<'_>, Vec<u8>, Vec<u8>, &str),
        replace: bool,
    ) -> zbus::Result<(OwnedObjectPath, OwnedObjectPath)>;

    #[zbus(property)]
    fn locked(&self) -> zbus::Result<bool>;
}

#[zbus::proxy(
    interface = "org.freedesktop.Secret.Item",
    default_service = "org.freedesktop.secrets",
    gen_blocking = false
)]
trait Item {
    fn get_secret(&self, session: &ObjectPath<'_>) -> zbus::Result<SecretStruct>;

    fn delete(&self) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "org.freedesktop.Secret.Prompt",
    default_service = "org.freedesktop.secrets",
    gen_blocking = false
)]
trait Prompt {
    fn dismiss(&self) -> zbus::Result<()>;
}

/// Which app's items this store reads and writes.
#[derive(Debug, Clone, Default)]
pub(super) struct Store {
    /// `app` attribute; istmo's app id when `None`.
    app_id: Option<String>,
}

impl Store {
    pub(super) const fn for_app(app_id: String) -> Self {
        Self {
            app_id: Some(app_id),
        }
    }

    fn app(&self) -> String {
        self.app_id.clone().unwrap_or_else(|| {
            istmo_core::path::data_dir()
                .file_name()
                .map_or_else(|| "app".to_owned(), |n| n.to_string_lossy().into_owned())
        })
    }

    pub(super) async fn availability(&self) -> StorageAvailability {
        let keyring = match Keyring::open(self.app()).await {
            Ok(keyring) => keyring,
            Err(err) => return availability_of(err),
        };
        match keyring.default_collection().await {
            Ok(collection) => match collection.locked().await {
                Ok(true) => StorageAvailability::Locked,
                Ok(false) => StorageAvailability::Available,
                Err(err) => availability_of(backend(err)),
            },
            Err(err) => availability_of(err),
        }
    }

    pub(super) async fn get(
        &self,
        namespace: &Namespace,
        key: &SecretKey,
    ) -> Result<Option<Vec<u8>>, SecureStorageError> {
        let keyring = Keyring::open(self.app()).await?;
        let (unlocked, locked) = keyring.search(namespace, Some(key)).await?;
        let Some(path) = unlocked.into_iter().next() else {
            return if locked.is_empty() {
                Ok(None)
            } else {
                Err(SecureStorageError::Locked)
            };
        };
        keyring.secret(path).await.map(Some)
    }

    pub(super) async fn set(
        &self,
        namespace: &Namespace,
        key: &SecretKey,
        value: &[u8],
    ) -> Result<(), SecureStorageError> {
        let keyring = Keyring::open(self.app()).await?;
        keyring.store(namespace, key, value).await
    }

    pub(super) async fn delete(
        &self,
        namespace: &Namespace,
        key: &SecretKey,
    ) -> Result<(), SecureStorageError> {
        let keyring = Keyring::open(self.app()).await?;
        keyring.remove(namespace, Some(key)).await
    }

    pub(super) async fn clear(&self, namespace: &Namespace) -> Result<(), SecureStorageError> {
        let keyring = Keyring::open(self.app()).await?;
        keyring.remove(namespace, None).await
    }
}

fn availability_of(err: SecureStorageError) -> StorageAvailability {
    match err {
        SecureStorageError::Locked => StorageAvailability::Locked,
        SecureStorageError::Unavailable(why) => StorageAvailability::Unavailable(why),
        other => StorageAvailability::Unavailable(other.to_string()),
    }
}

/// An open `plain` session on the user's Secret Service.
struct Keyring {
    connection: Connection,
    service: ServiceProxy<'static>,
    session: OwnedObjectPath,
    app: String,
}

impl Keyring {
    async fn open(app: String) -> Result<Self, SecureStorageError> {
        let connection = Connection::session()
            .await
            .map_err(|err| SecureStorageError::Unavailable(format!("no session bus: {err}")))?;
        let service = ServiceProxy::new(&connection).await.map_err(unreachable)?;
        let (_, session) = service
            .open_session("plain", &Value::from(""))
            .await
            .map_err(unreachable)?;
        Ok(Self {
            connection,
            service,
            session,
            app,
        })
    }

    /// The default collection, without unlocking it.
    async fn default_collection(&self) -> Result<CollectionProxy<'static>, SecureStorageError> {
        let path = self.service.read_alias("default").await.map_err(backend)?;
        if path.as_str() == NONE_PATH {
            return Err(SecureStorageError::Unavailable(
                "the Secret Service has no default collection".to_owned(),
            ));
        }
        CollectionProxy::builder(&self.connection)
            .path(path)
            .map_err(backend)?
            .build()
            .await
            .map_err(backend)
    }

    async fn store(
        &self,
        namespace: &Namespace,
        key: &SecretKey,
        value: &[u8],
    ) -> Result<(), SecureStorageError> {
        let collection = self.default_collection().await?;
        if collection.locked().await.map_err(backend)? {
            return Err(SecureStorageError::Locked);
        }
        let label = format!("{} secret {namespace}/{key}", self.app);
        let properties = HashMap::from([
            (
                "org.freedesktop.Secret.Item.Label",
                Value::from(label.as_str()),
            ),
            (
                "org.freedesktop.Secret.Item.Attributes",
                Value::from(self.attributes(namespace, Some(key))),
            ),
        ]);
        let secret = (
            self.session.as_ref(),
            Vec::new(),
            value.to_vec(),
            "application/octet-stream",
        );
        let (_, prompt) = collection
            .create_item(properties, &secret, true)
            .await
            .map_err(backend)?;
        self.refuse_prompt(prompt).await
    }

    /// Delete every item matching `namespace` (and `key`, if given).
    async fn remove(
        &self,
        namespace: &Namespace,
        key: Option<&SecretKey>,
    ) -> Result<(), SecureStorageError> {
        let (unlocked, locked) = self.search(namespace, key).await?;
        if !locked.is_empty() {
            return Err(SecureStorageError::Locked);
        }
        for path in unlocked {
            let item = self.item(path).await?;
            let prompt = item.delete().await.map_err(backend)?;
            self.refuse_prompt(prompt).await?;
        }
        Ok(())
    }

    async fn secret(&self, path: OwnedObjectPath) -> Result<Vec<u8>, SecureStorageError> {
        let item = self.item(path).await?;
        let (_, _, value, _) = item
            .get_secret(&self.session.as_ref())
            .await
            .map_err(backend)?;
        Ok(value)
    }

    async fn item(&self, path: OwnedObjectPath) -> Result<ItemProxy<'static>, SecureStorageError> {
        ItemProxy::builder(&self.connection)
            .path(path)
            .map_err(backend)?
            .build()
            .await
            .map_err(backend)
    }

    async fn search(
        &self,
        namespace: &Namespace,
        key: Option<&SecretKey>,
    ) -> Result<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>), SecureStorageError> {
        let attributes = self.attributes(namespace, key);
        let query = attributes.iter().map(|(k, v)| (*k, v.as_str())).collect();
        self.service.search_items(query).await.map_err(backend)
    }

    fn attributes(
        &self,
        namespace: &Namespace,
        key: Option<&SecretKey>,
    ) -> HashMap<&'static str, String> {
        let mut attributes = HashMap::from([
            ("xdg:schema", SCHEMA.to_owned()),
            ("app", self.app.clone()),
            ("namespace", namespace.as_str().to_owned()),
        ]);
        if let Some(key) = key {
            attributes.insert("key", key.as_str().to_owned());
        }
        attributes
    }

    /// The operation is done unless the service asked for a prompt, which
    /// is dismissed: showing it would need the user.
    async fn refuse_prompt(&self, prompt: OwnedObjectPath) -> Result<(), SecureStorageError> {
        if prompt.as_str() == NONE_PATH {
            return Ok(());
        }
        let proxy = PromptProxy::builder(&self.connection)
            .path(prompt)
            .map_err(backend)?
            .build()
            .await
            .map_err(backend)?;
        if let Err(err) = proxy.dismiss().await {
            tracing::debug!("dismissing a Secret Service prompt failed: {err}");
        }
        Err(SecureStorageError::Locked)
    }
}

fn error_name(err: &zbus::Error) -> Option<String> {
    match err {
        zbus::Error::MethodError(name, _, _) => Some(name.as_str().to_owned()),
        zbus::Error::FDO(fdo) => Some(zbus::DBusError::name(fdo.as_ref()).to_string()),
        _ => None,
    }
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "used as `map_err(unreachable)`"
)]
fn unreachable(err: zbus::Error) -> SecureStorageError {
    // A Secret Service that D-Bus failed to start (`Spawn.*`) is as absent
    // as one that is not installed.
    if error_name(&err).is_some_and(|name| {
        NO_SERVICE_ERRORS.contains(&name.as_str()) || name.starts_with(SPAWN_ERRORS)
    }) {
        SecureStorageError::Unavailable("no Secret Service on the session bus".to_owned())
    } else {
        backend(err)
    }
}

#[allow(clippy::needless_pass_by_value, reason = "used as `map_err(backend)`")]
fn backend(err: zbus::Error) -> SecureStorageError {
    if error_name(&err).as_deref() == Some(IS_LOCKED_ERROR) {
        SecureStorageError::Locked
    } else {
        SecureStorageError::Backend(format!("Secret Service: {err}"))
    }
}
