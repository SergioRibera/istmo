//! macOS system DNS.
//!
//! * Split DNS: one `/etc/resolver/<domain>` file per domain
//!   ([`super::resolver_files`]), which `mDNSResponder` picks up at once and
//!   which takes a port.
//! * Default resolver: the primary network service's DNS in the
//!   `SystemConfiguration` dynamic store (`State:/Network/Service/<id>/DNS`)
//!   gets the resolver as its only `ServerAddresses` (and `ServerPort`),
//!   keeping its search domains; the previous value is backed up as a
//!   property list next to the journal and put back on revert. The DHCP
//!   client rewrites that key when its lease renews, so a long-running
//!   service re-applies the routing after network changes.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType};
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::propertylist::{
    CFPropertyList, create_data, create_with_data, kCFPropertyListImmutable,
    kCFPropertyListXMLFormat_v1_0,
};
use core_foundation::string::CFString;
use system_configuration::dynamic_store::{SCDynamicStore, SCDynamicStoreBuilder};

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
    for domain in routing.domains() {
        let path = resolver_files::path(Path::new(RESOLVER_DIR), domain);
        record.push(journal, "resolver-file", path.display())?;
        match resolver_files::write(Path::new(RESOLVER_DIR), domain, &contents) {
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
