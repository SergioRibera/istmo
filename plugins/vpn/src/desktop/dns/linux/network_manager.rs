//! `NetworkManager` over D-Bus, for hosts where it writes
//! `/etc/resolv.conf` itself (`dns=default` or `dns=dnsmasq`).
//!
//! `NetworkManager` only takes DNS settings from devices it manages. The
//! tunnel device is made managed (an externally configured interface then
//! gets a generated connection that keeps its addresses), and its applied
//! connection is reapplied with the resolver in `ipv4.dns` / `ipv6.dns`,
//! the domains as routing-only `~domain` entries of `dns-search` (plus
//! `~.` for the default route) and a DNS priority: 1 for split DNS, a
//! large negative one for the default route so other connections' servers
//! are left out. With the dnsmasq plugin the domains are routed; in plain
//! mode `NetworkManager` writes the servers in priority order.
//! Reverting sets the device unmanaged again when it was unmanaged before,
//! otherwise reapplies the connection as it was.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use istmo_bus::Bus;
use zbus::{Connection, OwnedObjectPath, OwnedVariant, Variant};

use crate::desktop::dns::Record;
use crate::desktop::{DnsBackend, DnsError, DnsRouting, Interface, Journal};

const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const NM_DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const NM_DNS_MANAGER_PATH: &str = "/org/freedesktop/NetworkManager/DnsManager";
const NM_DNS_MANAGER: &str = "org.freedesktop.NetworkManager.DnsManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// DNS priorities, as `NetworkManager` orders them (lower first; negative
/// excludes connections of higher values).
const SPLIT_PRIORITY: i32 = 1;
const EXCLUSIVE_PRIORITY: i32 = -9999;
/// How long to wait for the device to get an applied connection.
const ACTIVATION_WAIT: Duration = Duration::from_secs(5);

/// `a{sa{sv}}`: a connection's settings by group.
pub(crate) type Settings = HashMap<String, HashMap<String, OwnedVariant>>;

fn error(
    op: &'static str,
    source: impl Into<Box<dyn std::error::Error + Send + Sync>>,
) -> DnsError {
    DnsError::backend(DnsBackend::NetworkManager, op, source)
}

/// A device whose applied connection carries the routing.
#[derive(Debug)]
pub(crate) struct NmDevice {
    /// Reverted later, maybe from another runtime than configured it.
    connection: Bus,
    device: OwnedObjectPath,
    was_managed: bool,
    original: Settings,
}

async fn device_path(connection: &Connection, name: &str) -> Result<OwnedObjectPath, DnsError> {
    connection
        .call_method(Some(NM), NM_PATH, Some(NM), "GetDeviceByIpIface", &(name,))
        .await
        .map_err(|source| error("find the device", source))?
        .body()
        .deserialize()
        .map_err(|source| error("find the device", source))
}

async fn managed(connection: &Connection, device: &OwnedObjectPath) -> Result<bool, DnsError> {
    let value: OwnedVariant = connection
        .call_method(
            Some(NM),
            device,
            Some(PROPERTIES),
            "Get",
            &(NM_DEVICE, "Managed"),
        )
        .await
        .map_err(|source| error("read Managed", source))?
        .body()
        .deserialize()
        .map_err(|source| error("read Managed", source))?;
    bool::try_from(value).map_err(|source| error("read Managed", source))
}

async fn set_managed(
    connection: &Connection,
    device: &OwnedObjectPath,
    managed: bool,
) -> Result<(), DnsError> {
    connection
        .call_method(
            Some(NM),
            device,
            Some(PROPERTIES),
            "Set",
            &(NM_DEVICE, "Managed", Variant::from(managed)),
        )
        .await
        .map(drop)
        .map_err(|source| error("set Managed", source))
}

async fn applied_connection(
    connection: &Connection,
    device: &OwnedObjectPath,
) -> Result<(Settings, u64), DnsError> {
    connection
        .call_method(
            Some(NM),
            device,
            Some(NM_DEVICE),
            "GetAppliedConnection",
            &(0u32,),
        )
        .await
        .map_err(|source| error("read the applied connection", source))?
        .body()
        .deserialize()
        .map_err(|source| error("read the applied connection", source))
}

async fn reapply(
    connection: &Connection,
    device: &OwnedObjectPath,
    settings: &Settings,
    version: u64,
) -> Result<(), DnsError> {
    connection
        .call_method(
            Some(NM),
            device,
            Some(NM_DEVICE),
            "Reapply",
            &(settings, version, 0u32),
        )
        .await
        .map(drop)
        .map_err(|source| error("reapply the connection", source))
}

impl NmDevice {
    pub(crate) async fn configure(
        interface: &Interface,
        routing: &DnsRouting,
        journal: &Journal,
        record: &mut Record,
    ) -> Result<Self, DnsError> {
        let connection = Bus::open_async("istmo-vpn-dns-bus", Connection::system())
            .await
            .map_err(|source| error("connect to the system bus", source))?;
        let device = device_path(&connection, interface.name()).await?;
        let was_managed = managed(&connection, &device).await?;
        if !was_managed {
            record.push(journal, "nm-unmanage", device.as_str())?;
            set_managed(&connection, &device, true).await?;
        }
        let applied = wait_for_connection(&connection, &device).await;
        let (original, version) = match applied {
            Ok(applied) => applied,
            Err(error) => {
                if !was_managed {
                    let _ = set_managed(&connection, &device, false).await;
                }
                return Err(error);
            }
        };
        let settings = with_routing(&original, routing)?;
        if let Err(error) = reapply(&connection, &device, &settings, version).await {
            if !was_managed {
                let _ = set_managed(&connection, &device, false).await;
            }
            return Err(error);
        }
        Ok(Self {
            connection,
            device,
            was_managed,
            original,
        })
    }

    pub(crate) async fn upstreams(
        &self,
        interface: &Interface,
    ) -> Result<Vec<SocketAddr>, DnsError> {
        let value: OwnedVariant = self
            .connection
            .call_method(
                Some(NM),
                NM_DNS_MANAGER_PATH,
                Some(PROPERTIES),
                "Get",
                &(NM_DNS_MANAGER, "Configuration"),
            )
            .await
            .map_err(|source| error("read the DNS configuration", source))?
            .body()
            .deserialize()
            .map_err(|source| error("read the DNS configuration", source))?;
        let entries: Vec<HashMap<String, OwnedVariant>> = value
            .try_into()
            .map_err(|source| error("decode the DNS configuration", source))?;
        Ok(upstreams_from(&entries, interface.name()))
    }

    /// Whether the device's applied connection still routes `routing`.
    pub(crate) async fn intact(&self, routing: &DnsRouting) -> Result<bool, DnsError> {
        let (settings, _) = applied_connection(&self.connection, &self.device).await?;
        Ok(carries(&settings, routing))
    }

    pub(crate) async fn revert(self) -> Result<(), DnsError> {
        if self.was_managed {
            let (_, version) = applied_connection(&self.connection, &self.device).await?;
            reapply(&self.connection, &self.device, &self.original, version).await
        } else {
            set_managed(&self.connection, &self.device, false).await
        }
    }
}

async fn wait_for_connection(
    connection: &Connection,
    device: &OwnedObjectPath,
) -> Result<(Settings, u64), DnsError> {
    let deadline = std::time::Instant::now() + ACTIVATION_WAIT;
    loop {
        match applied_connection(connection, device).await {
            Ok(applied) => return Ok(applied),
            Err(error) if std::time::Instant::now() >= deadline => return Err(error),
            Err(_) => {
                async_io::Timer::after(Duration::from_millis(200)).await;
            }
        }
    }
}

/// Servers `NetworkManager` uses on other devices (port 53).
fn upstreams_from(entries: &[HashMap<String, OwnedVariant>], own: &str) -> Vec<SocketAddr> {
    entries
        .iter()
        .filter(|entry| {
            entry
                .get("interface")
                .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
                .as_deref()
                != Some(own)
        })
        .filter_map(|entry| {
            let servers: Vec<String> = entry
                .get("nameservers")?
                .try_clone()
                .ok()?
                .try_into()
                .ok()?;
            Some(servers)
        })
        .flatten()
        .filter_map(|server| server.parse::<IpAddr>().ok())
        .map(|ip| SocketAddr::new(ip, 53))
        .collect()
}

/// The `dns-search` entries of `routing`: `~` marks what is routed without
/// completing short names.
fn search_entries(routing: &DnsRouting) -> impl Iterator<Item = String> + '_ {
    routing
        .domains()
        .iter()
        .map(|domain| {
            if routing.search_domains().contains(domain) {
                domain.clone()
            } else {
                format!("~{domain}")
            }
        })
        .chain(routing.is_default_route().then(|| "~.".to_owned()))
}

/// `settings` with the resolver, routing domains and priority of
/// `routing` in the group of the resolver's family.
pub(crate) fn with_routing(
    settings: &Settings,
    routing: &DnsRouting,
) -> Result<Settings, DnsError> {
    let mut settings = clone_settings(settings)?;
    let search: Vec<String> = search_entries(routing).collect();
    let priority = if routing.is_default_route() {
        EXCLUSIVE_PRIORITY
    } else {
        SPLIT_PRIORITY
    };
    let (group, dns) = match routing.resolver().ip() {
        IpAddr::V4(v4) => ("ipv4", Variant::from(vec![u32::from_ne_bytes(v4.octets())])),
        IpAddr::V6(v6) => ("ipv6", Variant::from(vec![v6.octets().to_vec()])),
    };
    let owned = |value: Variant<'_>| {
        OwnedVariant::try_from(value).map_err(|source| error("build the settings", source))
    };
    let entry = settings.entry(group.to_owned()).or_default();
    // NetworkManager refuses a connection carrying both the legacy and the
    // `-data` form of a key; the legacy `dns` is set here.
    entry.remove("dns-data");
    entry.remove("addresses");
    entry.remove("routes");
    entry.insert("dns".to_owned(), owned(dns)?);
    entry.insert("dns-search".to_owned(), owned(Variant::from(search))?);
    entry.insert("dns-priority".to_owned(), owned(Variant::from(priority))?);
    for other in ["ipv4", "ipv6"] {
        if let Some(group) = settings.get_mut(other) {
            group.remove("addresses");
            group.remove("routes");
        }
    }
    Ok(settings)
}

/// Whether `settings` hold the routing domains of `routing` in the group of
/// the resolver's family.
fn carries(settings: &Settings, routing: &DnsRouting) -> bool {
    let group = if routing.resolver().is_ipv6() {
        "ipv6"
    } else {
        "ipv4"
    };
    let Some(search) = settings
        .get(group)
        .and_then(|group| group.get("dns-search"))
        .and_then(|value| value.try_clone().ok())
        .and_then(|value| Vec::<String>::try_from(value).ok())
    else {
        return false;
    };
    let mut expected = search_entries(routing).peekable();
    expected.peek().is_some() && expected.all(|entry| search.contains(&entry))
}

fn clone_settings(settings: &Settings) -> Result<Settings, DnsError> {
    settings
        .iter()
        .map(|(group, values)| {
            let values = values
                .iter()
                .map(|(key, value)| {
                    value
                        .try_clone()
                        .map(|value| (key.clone(), value))
                        .map_err(|source| error("copy the settings", source))
                })
                .collect::<Result<HashMap<_, _>, _>>()?;
            Ok((group.clone(), values))
        })
        .collect()
}

/// Sets the devices a journal names unmanaged again.
pub(crate) async fn recover(record: &Record) -> Result<(), DnsError> {
    let devices: Vec<&str> = record.values("nm-unmanage").collect();
    if devices.is_empty() {
        return Ok(());
    }
    let connection = Connection::system()
        .await
        .map_err(|source| error("connect to the system bus", source))?;
    for device in devices {
        let device = OwnedObjectPath::try_from(device.to_owned())
            .map_err(|source| error("read the journal", source))?;
        set_managed(&connection, &device, false).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(v: Variant<'_>) -> OwnedVariant {
        OwnedVariant::try_from(v).unwrap()
    }

    fn base() -> Settings {
        let mut ipv4 = HashMap::new();
        ipv4.insert("method".to_owned(), value(Variant::from("manual")));
        ipv4.insert(
            "addresses".to_owned(),
            value(Variant::from(vec![vec![1u32, 32, 0]])),
        );
        ipv4.insert("dns-data".to_owned(), value(Variant::from(vec!["9.9.9.9"])));
        let mut settings = HashMap::new();
        settings.insert("ipv4".to_owned(), ipv4);
        settings
    }

    #[test]
    fn adds_routing_to_the_connection() {
        let routing =
            DnsRouting::new("100.100.100.100:53".parse().unwrap()).domain("acme.internal");
        let settings = with_routing(&base(), &routing).unwrap();
        let ipv4 = &settings["ipv4"];
        assert!(!ipv4.contains_key("dns-data"));
        assert!(!ipv4.contains_key("addresses"));
        let dns: Vec<u32> = ipv4["dns"].try_clone().unwrap().try_into().unwrap();
        assert_eq!(dns, vec![u32::from_ne_bytes([100, 100, 100, 100])]);
        let search: Vec<String> = ipv4["dns-search"].try_clone().unwrap().try_into().unwrap();
        assert_eq!(search, vec!["~acme.internal"]);
        let short = routing.search_domain("acme.internal");
        assert!(!carries(&settings, &short));
        let settings = with_routing(&base(), &short).unwrap();
        assert!(carries(&settings, &short));
        let search: Vec<String> = settings["ipv4"]["dns-search"]
            .try_clone()
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(search, vec!["acme.internal"]);
        let priority: i32 = ipv4["dns-priority"]
            .try_clone()
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(priority, SPLIT_PRIORITY);

        let v6 = DnsRouting::new("[fd00::53]:53".parse().unwrap()).default_route(true);
        let settings = with_routing(&base(), &v6).unwrap();
        let ipv6 = &settings["ipv6"];
        let dns: Vec<Vec<u8>> = ipv6["dns"].try_clone().unwrap().try_into().unwrap();
        assert_eq!(dns[0].len(), 16);
        let search: Vec<String> = ipv6["dns-search"].try_clone().unwrap().try_into().unwrap();
        assert_eq!(search, vec!["~."]);
        let priority: i32 = ipv6["dns-priority"]
            .try_clone()
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(priority, EXCLUSIVE_PRIORITY);
        assert_eq!(base()["ipv4"].len(), 3);
        assert!(carries(&settings, &v6));
        assert!(!carries(&base(), &v6));
    }

    #[test]
    fn upstreams_skip_the_own_device() {
        let entry = |iface: &str, servers: Vec<&str>| {
            let mut map = HashMap::new();
            map.insert("interface".to_owned(), value(Variant::from(iface)));
            map.insert("nameservers".to_owned(), value(Variant::from(servers)));
            map
        };
        let entries = vec![
            entry("wlan0", vec!["192.168.1.1", "fe80::1"]),
            entry("acme0", vec!["100.100.100.100"]),
        ];
        let upstreams = upstreams_from(&entries, "acme0");
        assert_eq!(upstreams.len(), 2);
        assert_eq!(upstreams[0], "192.168.1.1:53".parse().unwrap());
    }

    /// Asks the live `NetworkManager` for a device that does not exist:
    /// the call signature must be accepted and the device reported
    /// unknown.
    #[test]
    #[ignore = "needs NetworkManager on the system bus"]
    fn network_manager_knows_no_such_device() {
        async_io::block_on(async {
            let connection = Connection::system().await.unwrap();
            let error = device_path(&connection, "istmo-none0").await.unwrap_err();
            let message = format!("{error:?}");
            assert!(message.contains("UnknownDevice"), "{message}");
        });
    }
}
