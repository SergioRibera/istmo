//! macOS system DNS.
//!
//! * Split DNS: one `/etc/resolver/<domain>` file per domain
//!   ([`super::resolver_files`]), which `mDNSResponder` picks up at once and
//!   which takes a port. The search domains go in one more file,
//!   `search.<interface>`, with a `search` line and no server.
//! * Default resolver: the primary network service's DNS in the
//!   `SystemConfiguration` dynamic store (`State:/Network/Service/<id>/DNS`)
//!   gets the resolver as its only `ServerAddresses` (and `ServerPort`),
//!   keeping its search domains; the previous value is backed up as a
//!   property list next to the journal and put back on revert. The DHCP
//!   client rewrites that key when its lease renews, so a long-running
//!   service re-applies the routing after network changes.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType};
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::propertylist::{
    CFPropertyList, create_data, create_with_data, kCFPropertyListImmutable,
    kCFPropertyListXMLFormat_v1_0,
};
use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
use core_foundation::string::CFString;
use system_configuration::dynamic_store::{
    SCDynamicStore, SCDynamicStoreBuilder, SCDynamicStoreCallBackContext,
};

use super::{DnsBackend, DnsError, DnsRouting, Record, resolver_files};
use crate::desktop::{Interface, Journal};

const RESOLVER_DIR: &str = "/etc/resolver";
const GLOBAL_IPV4: &str = "State:/Network/Global/IPv4";
const GLOBAL_DNS: &str = "State:/Network/Global/DNS";
/// Key added to the DNS dictionary this module writes, holding the
/// interface name, to recognise it later.
const MARKER_KEY: &str = "IstmoVpnInterface";

fn error(
    op: &'static str,
    source: impl Into<Box<dyn std::error::Error + Send + Sync>>,
) -> DnsError {
    DnsError::backend(DnsBackend::MacSystemConfiguration, op, source)
}

/// What was applied: resolver files and, for the default route, the
/// replaced service key.
#[derive(Debug)]
pub(crate) struct Applied {
    files: Vec<PathBuf>,
    service: Option<ServiceOverride>,
}

#[derive(Debug)]
struct ServiceOverride {
    key: String,
    backup: Option<PathBuf>,
    previous_servers: Vec<SocketAddr>,
}

fn store() -> Result<SCDynamicStore, DnsError> {
    SCDynamicStoreBuilder::new("istmo-vpn")
        .build()
        .ok_or_else(|| error("open the dynamic store", "SCDynamicStoreCreate failed"))
}

/// The dictionary at `key`, typed by string keys.
fn dictionary(store: &SCDynamicStore, key: &str) -> Option<CFDictionary<CFString, CFType>> {
    let plist = store.get(key)?;
    let untyped = plist.downcast_into::<CFDictionary>()?;
    // SAFETY: dynamic store dictionaries are keyed by strings; the typed
    // view retains the same object.
    Some(unsafe { CFDictionary::wrap_under_get_rule(untyped.as_concrete_TypeRef()) })
}

fn string_value(dict: &CFDictionary<CFString, CFType>, key: &'static str) -> Option<String> {
    dict.find(CFString::from_static_string(key))
        .and_then(|value| value.downcast::<CFString>())
        .map(|value| value.to_string())
}

fn string_array(dict: &CFDictionary<CFString, CFType>, key: &'static str) -> Vec<String> {
    dict.find(CFString::from_static_string(key))
        .and_then(|value| value.downcast::<CFArray>())
        .map(|array| {
            // SAFETY: these arrays hold strings; the typed view retains
            // the same object.
            let typed: CFArray<CFString> =
                unsafe { CFArray::wrap_under_get_rule(array.as_concrete_TypeRef()) };
            typed.iter().map(|s| s.to_string()).collect()
        })
        .unwrap_or_default()
}

fn servers(dict: &CFDictionary<CFString, CFType>) -> Vec<SocketAddr> {
    string_array(dict, "ServerAddresses")
        .iter()
        .filter_map(|text| text.parse::<IpAddr>().ok())
        .map(|ip| SocketAddr::new(ip, 53))
        .collect()
}

fn strings(values: &[String]) -> CFType {
    let strings: Vec<CFString> = values.iter().map(|s| CFString::new(s)).collect();
    CFArray::from_CFTypes(&strings).as_CFType()
}

/// The DNS dictionary for `routing`, keeping `original`'s search domains.
fn override_dictionary(
    original: Option<&CFDictionary<CFString, CFType>>,
    interface: &str,
    resolver: SocketAddr,
) -> CFDictionary<CFString, CFType> {
    let mut pairs = vec![
        (
            CFString::from_static_string("ServerAddresses"),
            strings(&[resolver.ip().to_string()]),
        ),
        (
            CFString::from_static_string(MARKER_KEY),
            CFString::new(interface).as_CFType(),
        ),
    ];
    if resolver.port() != 53 {
        pairs.push((
            CFString::from_static_string("ServerPort"),
            CFNumber::from(i32::from(resolver.port())).as_CFType(),
        ));
    }
    if let Some(original) = original {
        let search = string_array(original, "SearchDomains");
        if !search.is_empty() {
            pairs.push((
                CFString::from_static_string("SearchDomains"),
                strings(&search),
            ));
        }
        if let Some(domain) = string_value(original, "DomainName") {
            pairs.push((
                CFString::from_static_string("DomainName"),
                CFString::new(&domain).as_CFType(),
            ));
        }
    }
    CFDictionary::from_CFType_pairs(&pairs)
}

#[expect(clippy::unused_async, reason = "same signature as the D-Bus backends")]
pub(super) async fn detect() -> Result<DnsBackend, DnsError> {
    Ok(DnsBackend::MacSystemConfiguration)
}

#[expect(clippy::unused_async, reason = "same signature as the D-Bus backends")]
pub(super) async fn apply(
    backend: DnsBackend,
    interface: &Interface,
    routing: &DnsRouting,
    journal: &Journal,
    record: &mut Record,
) -> Result<Applied, DnsError> {
    if backend != DnsBackend::MacSystemConfiguration {
        return Err(DnsError::NoBackend {
            reason: format!("{backend} is not available on macOS"),
        });
    }
    let mut applied = Applied {
        files: Vec::new(),
        service: None,
    };
    let contents = resolver_files::render(interface.name(), routing.resolver());
    let search = resolver_files::render_search(interface.name(), routing.search_domains())
        .map(|contents| (resolver_files::search_name(interface.name()), contents));
    let files = routing
        .domains()
        .iter()
        .map(|domain| (domain.as_str(), contents.as_str()))
        .chain(
            search
                .iter()
                .map(|(name, text)| (name.as_str(), text.as_str())),
        );
    for (name, contents) in files {
        let path = resolver_files::path(Path::new(RESOLVER_DIR), name);
        record.push(journal, "resolver-file", path.display())?;
        match resolver_files::write(Path::new(RESOLVER_DIR), name, contents) {
            Ok(path) => applied.files.push(path),
            Err(source) => {
                let _ = revert_applied(&mut applied);
                return Err(error("write a resolver file", source));
            }
        }
    }
    if routing.is_default_route()
        && let Err(failure) = override_primary(interface, routing, journal, record, &mut applied)
    {
        let _ = revert_applied(&mut applied);
        return Err(failure);
    }
    Ok(applied)
}

fn override_primary(
    interface: &Interface,
    routing: &DnsRouting,
    journal: &Journal,
    record: &mut Record,
    applied: &mut Applied,
) -> Result<(), DnsError> {
    let store = store()?;
    let primary = dictionary(&store, GLOBAL_IPV4)
        .and_then(|global| string_value(&global, "PrimaryService"))
        .ok_or_else(|| {
            error(
                "find the primary network service",
                "no primary service (offline?)",
            )
        })?;
    let key = format!("State:/Network/Service/{primary}/DNS");
    let original = store.get(key.as_str());
    let original_dict = dictionary(&store, &key);
    let backup = match &original {
        Some(plist) => {
            let data = create_data(plist.as_CFTypeRef(), kCFPropertyListXMLFormat_v1_0)
                .map_err(|e| error("back up the DNS settings", e.to_string()))?;
            let path = journal.sibling(".dns.plist");
            std::fs::write(&path, data.bytes())
                .map_err(|e| error("back up the DNS settings", e))?;
            Some(path)
        }
        None => None,
    };
    record.push(journal, "store-key", &key)?;
    if let Some(path) = &backup {
        record.push(journal, "store-backup", path.display())?;
    }
    let previous_servers = original_dict.as_ref().map(servers).unwrap_or_default();
    let value = override_dictionary(original_dict.as_ref(), interface.name(), routing.resolver());
    if !store.set(key.as_str(), value.to_untyped()) {
        return Err(error(
            "set the DNS settings",
            "SCDynamicStoreSetValue failed",
        ));
    }
    applied.service = Some(ServiceOverride {
        key,
        backup,
        previous_servers,
    });
    Ok(())
}

/// Puts the service key back while it still carries the marker.
fn restore_service(key: &str, backup: Option<&Path>) -> Result<(), DnsError> {
    let store = store()?;
    let ours =
        dictionary(&store, key).is_some_and(|dict| string_value(&dict, MARKER_KEY).is_some());
    if ours {
        match backup {
            Some(path) => {
                let bytes = std::fs::read(path).map_err(|e| error("read the DNS backup", e))?;
                let (plist, _) =
                    create_with_data(CFData::from_buffer(&bytes), kCFPropertyListImmutable)
                        .map_err(|e| error("read the DNS backup", e.to_string()))?;
                // SAFETY: `create_with_data` returned a new, owned property list.
                let plist = unsafe { CFPropertyList::wrap_under_create_rule(plist) };
                if !store.set_raw(key, &plist) {
                    return Err(error(
                        "restore the DNS settings",
                        "SCDynamicStoreSetValue failed",
                    ));
                }
            }
            None => {
                store.remove(key);
            }
        }
    }
    if let Some(path) = backup {
        let _ = std::fs::remove_file(path);
    }
    Ok(())
}

fn revert_applied(applied: &mut Applied) -> Result<(), DnsError> {
    let mut first = None;
    if let Some(service) = applied.service.take()
        && let Err(e) = restore_service(&service.key, service.backup.as_deref())
    {
        first.get_or_insert(e);
    }
    for path in std::mem::take(&mut applied.files) {
        if let Err(e) = resolver_files::remove(&path) {
            first.get_or_insert_with(|| error("remove a resolver file", e));
        }
    }
    first.map_or(Ok(()), Err)
}

#[expect(clippy::unused_async, reason = "same signature as the D-Bus backends")]
pub(super) async fn revert(
    _backend: DnsBackend,
    _interface: &Interface,
    applied: &mut Applied,
) -> Result<(), DnsError> {
    revert_applied(applied)
}

#[expect(clippy::unused_async, reason = "same signature as the D-Bus backends")]
pub(super) async fn upstreams(
    _backend: DnsBackend,
    _interface: &Interface,
    applied: &Applied,
) -> Result<Vec<SocketAddr>, DnsError> {
    if let Some(service) = &applied.service {
        return Ok(service.previous_servers.clone());
    }
    let store = store()?;
    Ok(dictionary(&store, GLOBAL_DNS)
        .map(|dict| servers(&dict))
        .unwrap_or_default())
}

#[expect(clippy::unused_async, reason = "same signature as the D-Bus backends")]
pub(super) async fn recover(record: &Record, _journal: &Journal) -> Result<(), DnsError> {
    let backup = record.values("store-backup").next().map(PathBuf::from);
    for key in record.values("store-key") {
        restore_service(key, backup.as_deref())?;
    }
    for path in record.values("resolver-file") {
        resolver_files::remove(Path::new(path)).map_err(|e| error("remove a resolver file", e))?;
    }
    Ok(())
}

/// Empties the caches of Directory Services and of `mDNSResponder`, which
/// drops its own on `SIGHUP`; there is no API for either.
#[expect(clippy::unused_async, reason = "same signature as the D-Bus backends")]
pub(super) async fn flush(_applied: &Applied) -> Result<bool, DnsError> {
    let run = |program: &str, args: &[&str]| {
        let status = std::process::Command::new(program)
            .args(args)
            .status()
            .map_err(|e| error("empty the DNS cache", e))?;
        if status.success() {
            Ok(())
        } else {
            Err(error(
                "empty the DNS cache",
                std::io::Error::other(format!("{program}: {status}")),
            ))
        }
    };
    run("/usr/bin/dscacheutil", &["-flushcache"])?;
    run("/usr/bin/killall", &["-HUP", "mDNSResponder"])?;
    Ok(true)
}

#[expect(clippy::unused_async, reason = "same signature as the D-Bus backends")]
pub(super) async fn intact(
    _backend: DnsBackend,
    _interface: &Interface,
    _routing: &DnsRouting,
    applied: &Applied,
) -> Result<Option<bool>, DnsError> {
    let files = applied
        .files
        .iter()
        .all(|path| resolver_files::is_ours(path));
    let service = match &applied.service {
        Some(service) => {
            let store = store()?;
            dictionary(&store, &service.key)
                .is_some_and(|dict| string_value(&dict, MARKER_KEY).is_some())
        }
        None => true,
    };
    Ok(Some(files && service))
}

/// Dynamic store keys whose changes are reported.
const WATCHED_PATTERNS: [&str; 3] = [
    "State:/Network/Service/.*/DNS",
    "State:/Network/Global/DNS",
    "State:/Network/Global/IPv4",
];

fn on_change(_store: SCDynamicStore, _keys: CFArray<CFString>, sender: &mut flume::Sender<()>) {
    let _ = sender.try_send(());
}

/// A thread running a run loop with a dynamic store subscribed to
/// [`WATCHED_PATTERNS`].
pub(crate) struct Watcher {
    receiver: flume::Receiver<()>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    pub(crate) fn new() -> io::Result<Self> {
        let (sender, receiver) = flume::bounded(1);
        let (ready_tx, ready_rx) = flume::bounded::<bool>(1);
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = Arc::clone(&stop);
            std::thread::Builder::new()
                .name("istmo-vpn-dns-watch".to_owned())
                .spawn(move || {
                    let store = SCDynamicStoreBuilder::new("istmo-vpn-watch")
                        .callback_context(SCDynamicStoreCallBackContext {
                            callout: on_change,
                            info: sender,
                        })
                        .build();
                    let Some(store) = store else {
                        let _ = ready_tx.send(false);
                        return;
                    };
                    let patterns: Vec<CFString> =
                        WATCHED_PATTERNS.iter().map(|p| CFString::new(p)).collect();
                    let keys: CFArray<CFString> = CFArray::from_CFTypes(&[]);
                    let subscribed =
                        store.set_notification_keys(&keys, &CFArray::from_CFTypes(&patterns));
                    let Some(source) = store.create_run_loop_source().filter(|_| subscribed) else {
                        let _ = ready_tx.send(false);
                        return;
                    };
                    // SAFETY: reading the framework's constant mode name.
                    let mode = unsafe { kCFRunLoopDefaultMode };
                    CFRunLoop::get_current().add_source(&source, mode);
                    let _ = ready_tx.send(true);
                    while !stop.load(Ordering::Relaxed) {
                        CFRunLoop::run_in_mode(mode, Duration::from_millis(500), false);
                    }
                })?
        };
        if ready_rx.recv() != Ok(true) {
            let _ = thread.join();
            return Err(io::Error::other("cannot subscribe to the dynamic store"));
        }
        Ok(Self {
            receiver,
            stop,
            thread: Some(thread),
        })
    }

    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "same signature as the inotify watcher"
    )]
    pub(crate) async fn changed(&mut self) -> io::Result<()> {
        self.receiver
            .recv_async()
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the DNS watcher stopped"))?;
        while self.receiver.try_recv().is_ok() {}
        Ok(())
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
