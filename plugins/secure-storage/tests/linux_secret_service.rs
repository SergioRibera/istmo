//! The Linux backend against a private session bus with a fake Secret
//! Service.
//!
//! The bus address reaches the backend through the environment, which a
//! test may not change while other threads run: the test re-runs itself
//! as a child process with `DBUS_SESSION_BUS_ADDRESS` set.

#![cfg(target_os = "linux")]
#![allow(
    clippy::significant_drop_tightening,
    clippy::too_many_lines,
    clippy::used_underscore_binding,
    reason = "a test fixture: one linear scenario over a lock-guarded fake"
)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use istmo_secure_storage::{
    DesktopSecureStorage, Namespace, SecretKey, SecretValue, SecureStorage, SecureStorageError,
    StorageAvailability,
};
use zbus::blocking::Connection;
use zbus::interface;
use zbus::object_server::ObjectServer;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

const CHILD: &str = "ISTMO_SECURE_STORAGE_SS_CHILD";
const COLLECTION: &str = "/org/freedesktop/secrets/collection/login";
const SESSION: &str = "/org/freedesktop/secrets/session/1";
const PROMPT: &str = "/org/freedesktop/secrets/prompt/1";

struct PrivateBus(Child, std::path::PathBuf);

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = std::fs::remove_file(&self.1);
    }
}

/// A session bus without service directories: nothing gets activated,
/// so "no Secret Service" answers at once instead of starting the
/// host's keyring.
const BUS_CONFIG: &str = r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#;

fn start_bus() -> Option<(PrivateBus, String)> {
    let config = std::env::temp_dir().join(format!(
        "istmo-secure-storage-bus-{}.conf",
        std::process::id()
    ));
    std::fs::write(&config, BUS_CONFIG).ok()?;
    let mut daemon = Command::new("dbus-daemon")
        .arg(format!("--config-file={}", config.display()))
        .args(["--nofork", "--print-address"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = daemon.stdout.take()?;
    let mut address = String::new();
    BufReader::new(stdout).read_line(&mut address).ok()?;
    Some((PrivateBus(daemon, config), address.trim().to_owned()))
}

#[test]
fn secret_service_round_trips() {
    if std::env::var_os(CHILD).is_some() {
        scenario();
        return;
    }
    let Some((_bus, address)) = start_bus() else {
        eprintln!("dbus-daemon not available; skipping");
        return;
    };
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "secret_service_round_trips", "--nocapture"])
        .env(CHILD, "1")
        .env("DBUS_SESSION_BUS_ADDRESS", &address)
        .status()
        .unwrap();
    assert!(status.success());
}

#[derive(Debug)]
struct StoredItem {
    path: String,
    attributes: HashMap<String, String>,
    secret: Vec<u8>,
    locked: bool,
}

#[derive(Debug, Default)]
struct State {
    items: Vec<StoredItem>,
    next_id: usize,
}

/// Switches the test flips to drive the fake.
#[derive(Debug, Default)]
struct Knobs {
    collection_locked: AtomicBool,
    prompt_on_create: AtomicBool,
    dismissed: AtomicUsize,
}

#[derive(Clone)]
struct FakeService {
    state: Arc<Mutex<State>>,
}

#[allow(
    clippy::needless_pass_by_value,
    clippy::unused_self,
    reason = "D-Bus method shapes the interface macro requires"
)]
#[interface(name = "org.freedesktop.Secret.Service")]
impl FakeService {
    fn open_session(&self, algorithm: &str, _input: Value<'_>) -> (OwnedValue, OwnedObjectPath) {
        assert_eq!(algorithm, "plain");
        (
            OwnedValue::from(0u32),
            ObjectPath::try_from(SESSION).unwrap().into(),
        )
    }

    fn search_items(
        &self,
        attributes: HashMap<String, String>,
    ) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
        let state = self.state.lock().unwrap();
        let mut unlocked = Vec::new();
        let mut locked = Vec::new();
        for item in &state.items {
            if attributes
                .iter()
                .all(|(k, v)| item.attributes.get(k) == Some(v))
            {
                let path = ObjectPath::try_from(item.path.clone()).unwrap().into();
                if item.locked {
                    locked.push(path);
                } else {
                    unlocked.push(path);
                }
            }
        }
        (unlocked, locked)
    }

    fn read_alias(&self, name: &str) -> OwnedObjectPath {
        assert_eq!(name, "default");
        ObjectPath::try_from(COLLECTION).unwrap().into()
    }
}

#[derive(Clone)]
struct FakeCollection {
    state: Arc<Mutex<State>>,
    knobs: Arc<Knobs>,
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "D-Bus method shapes the interface macro requires"
)]
#[interface(name = "org.freedesktop.Secret.Collection")]
impl FakeCollection {
    async fn create_item(
        &self,
        properties: HashMap<String, OwnedValue>,
        secret: (OwnedObjectPath, Vec<u8>, Vec<u8>, String),
        replace: bool,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (OwnedObjectPath, OwnedObjectPath) {
        assert!(replace);
        assert_eq!(secret.0.as_str(), SESSION);
        if self.knobs.prompt_on_create.load(Ordering::SeqCst) {
            return (
                ObjectPath::try_from("/").unwrap().into(),
                ObjectPath::try_from(PROMPT).unwrap().into(),
            );
        }
        let attributes: HashMap<String, String> = properties
            .get("org.freedesktop.Secret.Item.Attributes")
            .unwrap()
            .try_clone()
            .unwrap()
            .try_into()
            .unwrap();
        let path = {
            let mut state = self.state.lock().unwrap();
            if let Some(item) = state.items.iter_mut().find(|i| i.attributes == attributes) {
                item.secret = secret.2;
                return (
                    ObjectPath::try_from(item.path.clone()).unwrap().into(),
                    ObjectPath::try_from("/").unwrap().into(),
                );
            }
            state.next_id += 1;
            let path = format!("{COLLECTION}/{}", state.next_id);
            state.items.push(StoredItem {
                path: path.clone(),
                attributes,
                secret: secret.2,
                locked: false,
            });
            path
        };
        server
            .at(
                path.as_str(),
                FakeItem {
                    state: self.state.clone(),
                    path: path.clone(),
                },
            )
            .await
            .unwrap();
        (
            ObjectPath::try_from(path).unwrap().into(),
            ObjectPath::try_from("/").unwrap().into(),
        )
    }

    #[zbus(property)]
    fn locked(&self) -> bool {
        self.knobs.collection_locked.load(Ordering::SeqCst)
    }
}

struct FakeItem {
    state: Arc<Mutex<State>>,
    path: String,
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "D-Bus method shapes the interface macro requires"
)]
#[interface(name = "org.freedesktop.Secret.Item")]
impl FakeItem {
    fn get_secret(
        &self,
        session: ObjectPath<'_>,
    ) -> zbus::fdo::Result<(OwnedObjectPath, Vec<u8>, Vec<u8>, String)> {
        assert_eq!(session.as_str(), SESSION);
        let state = self.state.lock().unwrap();
        let item = state
            .items
            .iter()
            .find(|i| i.path == self.path)
            .ok_or_else(|| zbus::fdo::Error::UnknownObject(self.path.clone()))?;
        Ok((
            ObjectPath::try_from(SESSION).unwrap().into(),
            Vec::new(),
            item.secret.clone(),
            "application/octet-stream".to_owned(),
        ))
    }

    fn delete(&self) -> OwnedObjectPath {
        self.state
            .lock()
            .unwrap()
            .items
            .retain(|i| i.path != self.path);
        ObjectPath::try_from("/").unwrap().into()
    }
}

struct FakePrompt {
    knobs: Arc<Knobs>,
}

#[interface(name = "org.freedesktop.Secret.Prompt")]
impl FakePrompt {
    fn dismiss(&self) {
        self.knobs.dismissed.fetch_add(1, Ordering::SeqCst);
    }
}

fn scenario() {
    let storage = DesktopSecureStorage::default().with_app_id("istmo.test");
    let ns = Namespace::new("account-1").unwrap();
    let token = SecretKey::new("refresh_token").unwrap();
    let value = SecretValue::new(b"t1".to_vec()).unwrap();

    // Nobody owns org.freedesktop.secrets yet.
    assert!(matches!(
        pollster::block_on(storage.availability()),
        StorageAvailability::Unavailable(_)
    ));
    assert!(matches!(
        pollster::block_on(storage.get(ns.clone(), token.clone())),
        Err(SecureStorageError::Unavailable(_))
    ));

    let state = Arc::new(Mutex::new(State::default()));
    let knobs = Arc::new(Knobs::default());
    let connection = Connection::session().unwrap();
    let server = connection.object_server();
    server
        .at(
            "/org/freedesktop/secrets",
            FakeService {
                state: state.clone(),
            },
        )
        .unwrap();
    server
        .at(
            COLLECTION,
            FakeCollection {
                state: state.clone(),
                knobs: knobs.clone(),
            },
        )
        .unwrap();
    server
        .at(
            PROMPT,
            FakePrompt {
                knobs: knobs.clone(),
            },
        )
        .unwrap();
    connection.request_name("org.freedesktop.secrets").unwrap();

    assert_eq!(
        pollster::block_on(storage.availability()),
        StorageAvailability::Available
    );
    assert_eq!(
        pollster::block_on(storage.get(ns.clone(), token.clone())),
        Ok(None)
    );
    pollster::block_on(storage.set(ns.clone(), token.clone(), value.clone())).unwrap();
    assert_eq!(
        pollster::block_on(storage.get(ns.clone(), token.clone())),
        Ok(Some(value))
    );
    // Replacing keeps one item.
    let newer = SecretValue::new(b"t2".to_vec()).unwrap();
    pollster::block_on(storage.set(ns.clone(), token.clone(), newer.clone())).unwrap();
    assert_eq!(state.lock().unwrap().items.len(), 1);
    {
        let state = state.lock().unwrap();
        let attrs = &state.items[0].attributes;
        assert_eq!(attrs["xdg:schema"], "dev.istmo.secure_storage");
        assert_eq!(attrs["app"], "istmo.test");
        assert_eq!(attrs["namespace"], "account-1");
        assert_eq!(attrs["key"], "refresh_token");
    }
    assert_eq!(
        pollster::block_on(storage.get(ns.clone(), token.clone())),
        Ok(Some(newer))
    );

    // Another app's items are invisible.
    let other_app = DesktopSecureStorage::default().with_app_id("istmo.other");
    assert_eq!(
        pollster::block_on(other_app.get(ns.clone(), token.clone())),
        Ok(None)
    );

    // Clear removes the namespace only.
    let other_ns = Namespace::new("account-2").unwrap();
    pollster::block_on(storage.set(
        other_ns.clone(),
        token.clone(),
        SecretValue::new(b"o".to_vec()).unwrap(),
    ))
    .unwrap();
    pollster::block_on(storage.clear(ns.clone())).unwrap();
    assert_eq!(
        pollster::block_on(storage.get(ns.clone(), token.clone())),
        Ok(None)
    );
    assert!(
        pollster::block_on(storage.get(other_ns.clone(), token.clone()))
            .unwrap()
            .is_some()
    );

    // A locked item reads as Locked, and is not deleted.
    for item in &mut state.lock().unwrap().items {
        item.locked = true;
    }
    assert_eq!(
        pollster::block_on(storage.get(other_ns.clone(), token.clone())),
        Err(SecureStorageError::Locked)
    );
    assert_eq!(
        pollster::block_on(storage.delete(other_ns.clone(), token.clone())),
        Err(SecureStorageError::Locked)
    );
    assert_eq!(state.lock().unwrap().items.len(), 1);
    for item in &mut state.lock().unwrap().items {
        item.locked = false;
    }
    pollster::block_on(storage.delete(other_ns.clone(), token.clone())).unwrap();
    pollster::block_on(storage.delete(other_ns, token.clone())).unwrap();

    // A locked collection is Locked without a prompt.
    knobs.collection_locked.store(true, Ordering::SeqCst);
    assert_eq!(
        pollster::block_on(storage.availability()),
        StorageAvailability::Locked
    );
    assert_eq!(
        pollster::block_on(storage.set(
            ns.clone(),
            token.clone(),
            SecretValue::new(b"x".to_vec()).unwrap()
        )),
        Err(SecureStorageError::Locked)
    );
    knobs.collection_locked.store(false, Ordering::SeqCst);

    // A prompt the service asks for is dismissed, never shown.
    knobs.prompt_on_create.store(true, Ordering::SeqCst);
    assert_eq!(
        pollster::block_on(storage.set(ns, token, SecretValue::new(b"x".to_vec()).unwrap())),
        Err(SecureStorageError::Locked)
    );
    assert_eq!(knobs.dismissed.load(Ordering::SeqCst), 1);
}
