//! systemd-resolved over D-Bus.
//!
//! Per link, the resolver becomes the DNS server (`SetLinkDNS`, or
//! `SetLinkDNSEx` for a port other than 53) and the domains its routing
//! domains (`SetLinkDomains` with `route_only`), plus `.` and
//! `SetLinkDefaultRoute(true)` when it should see every name. A search
//! domain is one without `route_only`: resolved routes it too. LLMNR, mDNS,
//! DNSSEC and DNS-over-TLS are turned off on the link: the resolver is
//! expected to speak plain DNS for unsigned private zones. `RevertLink`
//! undoes everything; resolved also forgets the link with its interface.
//!
//! Check by hand: `resolvectl status <tun>` lists the server and
//! `~<domain>`; `resolvectl query <name>` answers from it.

use std::net::{IpAddr, SocketAddr};

use istmo_bus::Bus;
use zbus::export::serde::Serialize;
use zbus::{Connection, DynamicType, OwnedVariant};

use crate::desktop::{DnsBackend, DnsError, DnsRouting};

const RESOLVE1: &str = "org.freedesktop.resolve1";
const RESOLVE1_PATH: &str = "/org/freedesktop/resolve1";
const RESOLVE1_MANAGER: &str = "org.freedesktop.resolve1.Manager";
/// `AF_INET` / `AF_INET6` as resolved's D-Bus API uses them.
const AF_INET: i32 = 2;
const AF_INET6: i32 = 10;

fn error(op: &'static str, source: zbus::Error) -> DnsError {
    DnsError::backend(DnsBackend::SystemdResolved, op, source)
}

/// One `SetLinkDNSEx` server: family, address, port, TLS server name.
pub(crate) type DnsServerEx = (i32, Vec<u8>, u16, String);

/// The D-Bus calls that configure one link, as plain values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinkCalls {
    pub(crate) ifindex: i32,
    /// `SetLinkDNS` servers `(family, address bytes)` for port 53.
    pub(crate) dns: Option<Vec<(i32, Vec<u8>)>>,
    /// `SetLinkDNSEx` servers otherwise.
    pub(crate) dns_ex: Option<Vec<DnsServerEx>>,
    /// `SetLinkDomains` entries `(domain, route_only)`.
    pub(crate) domains: Vec<(String, bool)>,
    pub(crate) default_route: bool,
}

impl LinkCalls {
    pub(crate) fn new(ifindex: u32, routing: &DnsRouting) -> Result<Self, DnsError> {
        let index = link_index(ifindex)?;
        let resolver = routing.resolver();
        let (family, address) = match resolver.ip() {
            IpAddr::V4(v4) => (AF_INET, v4.octets().to_vec()),
            IpAddr::V6(v6) => (AF_INET6, v6.octets().to_vec()),
        };
        let (dns, dns_ex) = if resolver.port() == 53 {
            (Some(vec![(family, address)]), None)
        } else {
            (
                None,
                Some(vec![(family, address, resolver.port(), String::new())]),
            )
        };
        let mut domains: Vec<(String, bool)> = routing
            .domains()
            .iter()
            .map(|domain| {
                let route_only = !routing.search_domains().contains(domain);
                (domain.clone(), route_only)
            })
            .collect();
        if routing.is_default_route() {
            domains.push((".".to_owned(), true));
        }
        Ok(Self {
            ifindex: index,
            dns,
            dns_ex,
            domains,
            default_route: routing.is_default_route(),
        })
    }
}

fn link_index(ifindex: u32) -> Result<i32, DnsError> {
    i32::try_from(ifindex).map_err(|_| {
        DnsError::backend(
            DnsBackend::SystemdResolved,
            "use the interface index",
            format!("interface index {ifindex} does not fit an int32"),
        )
    })
}

/// A link configured in systemd-resolved.
#[derive(Debug)]
pub(crate) struct ResolvedLink {
    /// Reverted later, maybe from another runtime than configured it.
    connection: Bus,
    ifindex: i32,
}

impl ResolvedLink {
    /// Configures link `ifindex` with `routing`; undoes the link on
    /// failure.
    pub(crate) async fn configure(ifindex: u32, routing: &DnsRouting) -> Result<Self, DnsError> {
        let calls = LinkCalls::new(ifindex, routing)?;
        let link = Self::connect(ifindex).await?;
        if let Err(error) = link.apply(&calls).await {
            let _ = link.revert().await;
            return Err(error);
        }
        Ok(link)
    }

    /// Connects to resolved for link `ifindex` without changing it.
    pub(crate) async fn connect(ifindex: u32) -> Result<Self, DnsError> {
        let ifindex = link_index(ifindex)?;
        let connection = Bus::open_async("istmo-vpn-dns-bus", Connection::system())
            .await
            .map_err(|source| error("connect to the system bus", source))?;
        Ok(Self {
            connection,
            ifindex,
        })
    }

    async fn apply(&self, calls: &LinkCalls) -> Result<(), DnsError> {
        let index = self.ifindex;
        if let Some(dns) = &calls.dns {
            self.call("SetLinkDNS", &(index, dns)).await?;
        }
        if let Some(dns_ex) = &calls.dns_ex {
            self.call("SetLinkDNSEx", &(index, dns_ex)).await?;
        }
        self.call("SetLinkDomains", &(index, &calls.domains))
            .await?;
        self.call("SetLinkDefaultRoute", &(index, calls.default_route))
            .await?;
        self.call("SetLinkLLMNR", &(index, "no")).await?;
        self.call("SetLinkMulticastDNS", &(index, "no")).await?;
        self.call("SetLinkDNSSEC", &(index, "no")).await?;
        self.call("SetLinkDNSOverTLS", &(index, "no")).await?;
        Ok(())
    }

    /// Servers resolved uses on other links and globally (port 53).
    pub(crate) async fn upstreams(&self) -> Result<Vec<SocketAddr>, DnsError> {
        let reply = self
            .connection
            .call_method(
                Some(RESOLVE1),
                RESOLVE1_PATH,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(RESOLVE1_MANAGER, "DNS"),
            )
            .await
            .map_err(|source| error("read DNS servers", source))?;
        let value: OwnedVariant = reply
            .body()
            .deserialize()
            .map_err(|source| error("decode DNS servers", source))?;
        let servers: Vec<(i32, i32, Vec<u8>)> = value
            .try_into()
            .map_err(|source| error("decode DNS servers", source))?;
        Ok(upstreams_excluding(&servers, self.ifindex))
    }

    /// Empties the caches of every link; resolved has no call for one.
    pub(crate) async fn flush(&self) -> Result<(), DnsError> {
        self.call("FlushCaches", &()).await
    }

    /// Hands the link back to resolved's defaults.
    pub(crate) async fn revert(&self) -> Result<(), DnsError> {
        match self.call("RevertLink", &(self.ifindex,)).await {
            // The link is gone with its interface: nothing to revert.
            Err(DnsError::Backend { source, .. }) if is_no_such_link(&*source) => Ok(()),
            other => other,
        }
    }

    async fn call<B>(&self, method: &'static str, body: &B) -> Result<(), DnsError>
    where
        B: Serialize + DynamicType + Sync,
    {
        self.connection
            .call_method(
                Some(RESOLVE1),
                RESOLVE1_PATH,
                Some(RESOLVE1_MANAGER),
                method,
                body,
            )
            .await
            .map(drop)
            .map_err(|source| error(method, source))
    }
}

fn is_no_such_link(error: &(dyn std::error::Error + Send + Sync)) -> bool {
    error.to_string().contains("NoSuchLink")
}

/// Servers of the `DNS` property `(ifindex, family, address)`, without
/// those of `own`.
fn upstreams_excluding(servers: &[(i32, i32, Vec<u8>)], own: i32) -> Vec<SocketAddr> {
    servers
        .iter()
        .filter(|(ifindex, _, _)| *ifindex != own)
        .filter_map(|(_, family, address)| {
            let ip = match (*family, address.len()) {
                (AF_INET, 4) => IpAddr::from(<[u8; 4]>::try_from(address.as_slice()).ok()?),
                (AF_INET6, 16) => IpAddr::from(<[u8; 16]>::try_from(address.as_slice()).ok()?),
                _ => return None,
            };
            Some(SocketAddr::new(ip, 53))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    fn routing(port: u16, default_route: bool) -> DnsRouting {
        DnsRouting::new(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(100, 100, 100, 100)),
            port,
        ))
        .domain("acme.example")
        .domain("64.100.in-addr.arpa")
        .default_route(default_route)
    }

    #[test]
    fn builds_split_dns_calls() {
        let calls = LinkCalls::new(7, &routing(53, false)).unwrap();
        assert_eq!(calls.ifindex, 7);
        assert_eq!(calls.dns, Some(vec![(AF_INET, vec![100, 100, 100, 100])]));
        assert_eq!(calls.dns_ex, None);
        assert_eq!(
            calls.domains,
            vec![
                ("acme.example".to_owned(), true),
                ("64.100.in-addr.arpa".to_owned(), true)
            ]
        );
        assert!(!calls.default_route);
    }

    #[test]
    fn a_search_domain_is_not_route_only() {
        let routing = routing(53, true).search_domain("Acme.Example.");
        let calls = LinkCalls::new(7, &routing).unwrap();
        assert_eq!(
            calls.domains,
            vec![
                ("acme.example".to_owned(), false),
                ("64.100.in-addr.arpa".to_owned(), true),
                (".".to_owned(), true),
            ]
        );
    }

    #[test]
    fn default_route_and_custom_port() {
        let calls = LinkCalls::new(3, &routing(5353, true)).unwrap();
        assert_eq!(calls.dns, None);
        assert_eq!(
            calls.dns_ex,
            Some(vec![(
                AF_INET,
                vec![100, 100, 100, 100],
                5353,
                String::new()
            )])
        );
        assert_eq!(calls.domains.last(), Some(&(".".to_owned(), true)));
        assert!(calls.default_route);
        assert!(LinkCalls::new(u32::MAX, &routing(53, false)).is_err());
    }

    #[test]
    fn upstreams_skip_the_own_link() {
        let servers = vec![
            (0, AF_INET, vec![9, 9, 9, 9]),
            (
                2,
                AF_INET6,
                Ipv4Addr::LOCALHOST.to_ipv6_mapped().octets().to_vec(),
            ),
            (7, AF_INET, vec![100, 100, 100, 100]),
            (3, AF_INET, vec![1, 2, 3]),
        ];
        let upstreams = upstreams_excluding(&servers, 7);
        assert_eq!(upstreams.len(), 2);
        assert_eq!(upstreams[0], "9.9.9.9:53".parse().unwrap());
    }

    /// Reads the live `DNS` property; needs systemd-resolved.
    #[test]
    #[ignore = "needs systemd-resolved on the system bus"]
    fn reads_upstreams_from_resolved() {
        async_io::block_on(async {
            let link = ResolvedLink::connect(u32::MAX >> 1).await.unwrap();
            let upstreams = link.upstreams().await.unwrap();
            assert_ne!(upstreams.len(), 0);
        });
    }

    /// Sends the real calls for a link that does not exist: resolved must
    /// reject the link (or the caller's privileges), never the arguments.
    #[test]
    #[ignore = "needs systemd-resolved on the system bus"]
    fn resolved_accepts_the_call_signatures() {
        async_io::block_on(async {
            let error = ResolvedLink::configure(999_999, &routing(53, false))
                .await
                .unwrap_err();
            let message = format!("{error:?}");
            assert!(!message.contains("InvalidArgs"), "{message}");
            assert!(
                message.contains("NoSuchLink")
                    || message.contains("AccessDenied")
                    || message.contains("InteractiveAuthorizationRequired"),
                "{message}"
            );
            let ex = ResolvedLink::configure(999_999, &routing(5353, true))
                .await
                .unwrap_err();
            assert!(!format!("{ex:?}").contains("InvalidArgs"), "{ex:?}");
        });
    }
}
