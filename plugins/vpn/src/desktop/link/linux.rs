//! Linux: link up through `SIOCSIFFLAGS`, addresses and routes over a
//! blocking rtnetlink socket (the kernel acknowledges each request
//! inline). IPv6 addresses carry `IFA_F_NODAD`; routes go to the main
//! table with the interface as output. The same socket replaces the root
//! qdisc of the TUN devices istmo creates, dumps the host's links and
//! addresses, and installs the policy routing rules and dedicated table
//! of a socket bypass.

use std::io;
use std::net::IpAddr;

use netlink_packet_core::{
    NLM_F_ACK, NLM_F_CREATE, NLM_F_DUMP, NLM_F_REPLACE, NLM_F_REQUEST, NetlinkMessage,
    NetlinkPayload,
};
use netlink_packet_route::address::{AddressAttribute, AddressFlags, AddressMessage};
use netlink_packet_route::link::LinkMessage;
use netlink_packet_route::route::{
    RouteAddress, RouteAttribute, RouteHeader, RouteMessage, RouteProtocol, RouteScope, RouteType,
};
use netlink_packet_route::rule::{RuleAction as KernelAction, RuleAttribute, RuleMessage};
use netlink_packet_route::tc::{TcAttribute, TcHandle, TcMessage};
use netlink_packet_route::{AddressFamily, RouteNetlinkMessage};
use netlink_sys::protocols::NETLINK_ROUTE;
use netlink_sys::{Socket, SocketAddr};

use super::{DefaultRoute, LinkError};
pub(super) use crate::desktop::tun::unix::set_up as link_up;
use crate::desktop::{Interface, IpPrefix};

/// A policy routing rule (`ip rule add …`), ordered as the kernel tries
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct PolicyRule {
    pub(crate) priority: u32,
    pub(crate) ipv6: bool,
    /// Only packets carrying this firewall mark, matched on the whole mark.
    pub(crate) mark: Option<u32>,
    /// Only packets to this prefix, of the rule's family.
    pub(crate) to: Option<IpPrefix>,
    pub(crate) action: RuleAction,
}

/// A removal of a rule that keeps succeeding stops after this many: the
/// kernel keeps duplicate rules, and a crashed run may have left a few.
const MAX_DUPLICATES: usize = 16;

/// What a [`PolicyRule`] does with the packets it matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RuleAction {
    /// Looks `table` up, ignoring the routes whose prefix is
    /// `suppress_prefix_len` bits long or shorter.
    Lookup {
        table: u32,
        suppress_prefix_len: Option<u32>,
    },
    /// Fails the lookup with `ENETUNREACH`.
    Unreachable,
}

/// A connected rtnetlink socket.
#[derive(Debug)]
pub(crate) struct Backend {
    socket: Socket,
    sequence: u32,
}

impl Backend {
    pub(crate) fn open() -> io::Result<Self> {
        let mut socket = Socket::new(NETLINK_ROUTE)?;
        socket.bind_auto()?;
        socket.connect(&SocketAddr::new(0, 0))?;
        Ok(Self {
            socket,
            sequence: 0,
        })
    }

    /// Makes `noqueue` the root qdisc of interface `index`
    /// (`tc qdisc replace dev … root noqueue`): packets go straight to the
    /// device, and GSO packets reach it whole whatever qdisc the system
    /// would attach by default.
    pub(crate) fn set_root_noqueue(&mut self, index: u32) -> io::Result<()> {
        let message = noqueue_message(index)?;
        self.request(
            RouteNetlinkMessage::NewQueueDiscipline(message),
            NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE | NLM_F_REPLACE,
        )
    }

    pub(super) fn add_address(
        &mut self,
        interface: &Interface,
        address: IpPrefix,
    ) -> io::Result<()> {
        self.request(
            RouteNetlinkMessage::NewAddress(address_message(interface.index(), address)),
            NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE | NLM_F_REPLACE,
        )
    }

    pub(super) fn remove_address(
        &mut self,
        interface: &Interface,
        address: IpPrefix,
    ) -> io::Result<()> {
        self.request(
            RouteNetlinkMessage::DelAddress(address_message(interface.index(), address)),
            NLM_F_REQUEST | NLM_F_ACK,
        )
    }

    pub(super) fn add_route(
        &mut self,
        interface: &Interface,
        route: IpPrefix,
        gateway: Option<IpAddr>,
    ) -> io::Result<()> {
        self.add_table_route(MAIN_TABLE, interface, route, gateway)
    }

    pub(super) fn remove_route(
        &mut self,
        interface: &Interface,
        route: IpPrefix,
        gateway: Option<IpAddr>,
    ) -> io::Result<()> {
        self.remove_table_route(MAIN_TABLE, interface, route, gateway)
    }

    /// Adds (or replaces) `route` through `interface` in routing table
    /// `table`.
    pub(crate) fn add_table_route(
        &mut self,
        table: u32,
        interface: &Interface,
        route: IpPrefix,
        gateway: Option<IpAddr>,
    ) -> io::Result<()> {
        self.request(
            RouteNetlinkMessage::NewRoute(route_message_in(
                table,
                interface.index(),
                route,
                gateway,
            )),
            NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE | NLM_F_REPLACE,
        )
    }

    /// Removes `route` through `interface` from routing table `table`.
    pub(crate) fn remove_table_route(
        &mut self,
        table: u32,
        interface: &Interface,
        route: IpPrefix,
        gateway: Option<IpAddr>,
    ) -> io::Result<()> {
        self.request(
            RouteNetlinkMessage::DelRoute(route_message_in(
                table,
                interface.index(),
                route,
                gateway,
            )),
            NLM_F_REQUEST | NLM_F_ACK,
        )
    }

    /// Removes every route of both families from routing table `table`;
    /// returns how many were removed.
    pub(crate) fn flush_table(&mut self, table: u32) -> io::Result<usize> {
        let replies = self.dump(RouteNetlinkMessage::GetRoute(RouteMessage::default()))?;
        let mut removed = 0;
        for reply in replies {
            let RouteNetlinkMessage::NewRoute(route) = reply else {
                continue;
            };
            if route_table(&route) != table {
                continue;
            }
            match self.request(
                RouteNetlinkMessage::DelRoute(route),
                NLM_F_REQUEST | NLM_F_ACK,
            ) {
                Ok(()) => removed += 1,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(removed)
    }

    /// Adds `rule`. The kernel keeps duplicates, so callers remove an
    /// identical rule first.
    pub(crate) fn add_rule(&mut self, rule: &PolicyRule) -> io::Result<()> {
        self.request(
            RouteNetlinkMessage::NewRule(rule_message(rule)),
            NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE,
        )
    }

    /// Removes one rule identical to `rule`; `NotFound` when there is none.
    pub(crate) fn remove_rule(&mut self, rule: &PolicyRule) -> io::Result<()> {
        self.request(
            RouteNetlinkMessage::DelRule(rule_message(rule)),
            NLM_F_REQUEST | NLM_F_ACK,
        )
    }

    /// Removes `rule` and its duplicates; fine when there is none.
    pub(crate) fn remove_every_rule(&mut self, rule: &PolicyRule) -> Result<(), LinkError> {
        for _ in 0..MAX_DUPLICATES {
            match self.remove_rule(rule) {
                Ok(()) => {}
                Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(source) => {
                    return Err(LinkError::os("remove routing rule", rule.priority, source));
                }
            }
        }
        Ok(())
    }

    /// Default routes of the main table for one family.
    pub(super) fn default_routes(&mut self, ipv6: bool) -> io::Result<Vec<DefaultRoute>> {
        let mut query = RouteMessage::default();
        query.header.address_family = if ipv6 {
            AddressFamily::Inet6
        } else {
            AddressFamily::Inet
        };
        let replies = self.dump(RouteNetlinkMessage::GetRoute(query))?;
        Ok(replies
            .into_iter()
            .filter_map(|reply| match reply {
                RouteNetlinkMessage::NewRoute(route) => default_route(&route),
                _ => None,
            })
            .collect())
    }

    /// Every link of the namespace (`RTM_GETLINK` dump).
    pub(crate) fn links(&mut self) -> io::Result<Vec<LinkMessage>> {
        let replies = self.dump(RouteNetlinkMessage::GetLink(LinkMessage::default()))?;
        Ok(replies
            .into_iter()
            .filter_map(|reply| match reply {
                RouteNetlinkMessage::NewLink(link) => Some(link),
                _ => None,
            })
            .collect())
    }

    /// Every address of both families (`RTM_GETADDR` dump).
    pub(crate) fn addresses(&mut self) -> io::Result<Vec<AddressMessage>> {
        let replies = self.dump(RouteNetlinkMessage::GetAddress(AddressMessage::default()))?;
        Ok(replies
            .into_iter()
            .filter_map(|reply| match reply {
                RouteNetlinkMessage::NewAddress(address) => Some(address),
                _ => None,
            })
            .collect())
    }

    /// Sends a dump request and collects every reply until `NLMSG_DONE`.
    fn dump(&mut self, message: RouteNetlinkMessage) -> io::Result<Vec<RouteNetlinkMessage>> {
        self.sequence = self.sequence.wrapping_add(1);
        let mut request = NetlinkMessage::from(message);
        request.header.flags = NLM_F_REQUEST | NLM_F_DUMP;
        request.header.sequence_number = self.sequence;
        request.finalize();
        let mut buf = vec![0u8; request.buffer_len()];
        request.serialize(&mut buf);
        self.socket.send(&buf, 0)?;

        let mut out = Vec::new();
        let mut reply = Vec::with_capacity(32 * 1024);
        loop {
            reply.clear();
            self.socket.recv(&mut reply, 0)?;
            let mut offset = 0;
            while offset < reply.len() {
                let message = NetlinkMessage::<RouteNetlinkMessage>::deserialize(&reply[offset..])
                    .map_err(|error| {
                        io::Error::new(io::ErrorKind::InvalidData, error.to_string())
                    })?;
                let length = usize::try_from(message.header.length).unwrap_or(0);
                if length == 0 {
                    break;
                }
                offset += length;
                if message.header.sequence_number != self.sequence {
                    continue;
                }
                match message.payload {
                    NetlinkPayload::InnerMessage(inner) => out.push(inner),
                    NetlinkPayload::Done(_) => return Ok(out),
                    NetlinkPayload::Error(error) => {
                        return error.code.map_or(Ok(out), |code| {
                            Err(errno_error(code.get().saturating_neg()))
                        });
                    }
                    _ => {}
                }
            }
        }
    }

    /// Sends one request and waits for its acknowledgement. Objects that
    /// no longer exist come back as [`io::ErrorKind::NotFound`].
    fn request(&mut self, message: RouteNetlinkMessage, flags: u16) -> io::Result<()> {
        self.sequence = self.sequence.wrapping_add(1);
        let mut request = NetlinkMessage::from(message);
        request.header.flags = flags;
        request.header.sequence_number = self.sequence;
        request.finalize();
        let mut buf = vec![0u8; request.buffer_len()];
        request.serialize(&mut buf);
        self.socket.send(&buf, 0)?;

        let mut reply = Vec::with_capacity(8192);
        loop {
            reply.clear();
            self.socket.recv(&mut reply, 0)?;
            let mut offset = 0;
            while offset < reply.len() {
                let bytes = &reply[offset..];
                let message =
                    NetlinkMessage::<RouteNetlinkMessage>::deserialize(bytes).map_err(|error| {
                        io::Error::new(io::ErrorKind::InvalidData, error.to_string())
                    })?;
                let length = usize::try_from(message.header.length).unwrap_or(0);
                if length == 0 {
                    break;
                }
                offset += length;
                if message.header.sequence_number != self.sequence {
                    continue;
                }
                match message.payload {
                    NetlinkPayload::Error(error) => {
                        return error
                            .code
                            .map_or(Ok(()), |code| Err(errno_error(code.get().saturating_neg())));
                    }
                    NetlinkPayload::Done(_) => return Ok(()),
                    _ => {}
                }
            }
        }
    }
}

/// `errno` as an I/O error, with "already gone" errors as `NotFound`.
fn errno_error(errno: i32) -> io::Error {
    let error = io::Error::from_raw_os_error(errno);
    if matches!(
        errno,
        libc::ENOENT | libc::ENODEV | libc::ESRCH | libc::EADDRNOTAVAIL
    ) {
        io::Error::new(io::ErrorKind::NotFound, error)
    } else {
        error
    }
}

/// `RTM_NEWADDR` / `RTM_DELADDR` body for `address` on interface `index`.
fn address_message(index: u32, address: IpPrefix) -> AddressMessage {
    let mut message = AddressMessage::default();
    message.header.index = index;
    message.header.prefix_len = address.prefix_len();
    let ip = address.addr();
    message.header.family = match ip {
        IpAddr::V4(_) => AddressFamily::Inet,
        IpAddr::V6(_) => AddressFamily::Inet6,
    };
    message.attributes.push(AddressAttribute::Address(ip));
    message.attributes.push(AddressAttribute::Local(ip));
    if let IpAddr::V4(v4) = ip
        && address.prefix_len() < 31
    {
        let broadcast = u32::from(v4) | (u32::MAX >> address.prefix_len());
        message
            .attributes
            .push(AddressAttribute::Broadcast(broadcast.into()));
    }
    if ip.is_ipv6() {
        message
            .attributes
            .push(AddressAttribute::Flags(AddressFlags::Nodad));
    }
    message
}

/// The main routing table's id.
const MAIN_TABLE: u32 = RouteHeader::RT_TABLE_MAIN as u32;

/// The table a route belongs to: the `RTA_TABLE` attribute, which holds
/// ids above 255, or else the header's byte.
fn route_table(route: &RouteMessage) -> u32 {
    route
        .attributes
        .iter()
        .find_map(|a| match a {
            RouteAttribute::Table(table) => Some(*table),
            _ => None,
        })
        .unwrap_or_else(|| u32::from(route.header.table))
}

/// A main-table unicast default route as [`DefaultRoute`].
fn default_route(route: &RouteMessage) -> Option<DefaultRoute> {
    if route.header.destination_prefix_length != 0
        || route_table(route) != MAIN_TABLE
        || route.header.kind != RouteType::Unicast
    {
        return None;
    }
    let mut index = None;
    let mut gateway = None;
    let mut metric = 0;
    for attribute in &route.attributes {
        match attribute {
            RouteAttribute::Oif(oif) => index = Some(*oif),
            RouteAttribute::Gateway(RouteAddress::Inet(v4)) => gateway = Some(IpAddr::V4(*v4)),
            RouteAttribute::Gateway(RouteAddress::Inet6(v6)) => gateway = Some(IpAddr::V6(*v6)),
            RouteAttribute::Priority(priority) => metric = *priority,
            _ => {}
        }
    }
    Some(DefaultRoute {
        index: index?,
        gateway,
        metric,
    })
}

/// `RTM_NEWROUTE` / `RTM_DELROUTE` body: `route` through interface
/// `index` in the main table, through `gateway` when given.
#[cfg(test)]
fn route_message(index: u32, route: IpPrefix, gateway: Option<IpAddr>) -> RouteMessage {
    route_message_in(MAIN_TABLE, index, route, gateway)
}

/// The header's table byte for `table`: ids above 255 travel only in the
/// `RTA_TABLE` attribute, with `RT_TABLE_UNSPEC` in the header.
fn table_byte(table: u32) -> u8 {
    u8::try_from(table).unwrap_or(RouteHeader::RT_TABLE_UNSPEC)
}

/// `RTM_NEWROUTE` / `RTM_DELROUTE` body: `route` through interface
/// `index` in routing table `table`, through `gateway` when given.
fn route_message_in(
    table: u32,
    index: u32,
    route: IpPrefix,
    gateway: Option<IpAddr>,
) -> RouteMessage {
    let mut message = RouteMessage::default();
    message.header.table = table_byte(table);
    if table != MAIN_TABLE {
        message.attributes.push(RouteAttribute::Table(table));
    }
    message.header.protocol = RouteProtocol::Static;
    message.header.scope = RouteScope::Universe;
    message.header.kind = RouteType::Unicast;
    message.header.destination_prefix_length = route.prefix_len();
    let destination = match route.network() {
        IpAddr::V4(v4) => {
            message.header.address_family = AddressFamily::Inet;
            RouteAddress::Inet(v4)
        }
        IpAddr::V6(v6) => {
            message.header.address_family = AddressFamily::Inet6;
            RouteAddress::Inet6(v6)
        }
    };
    if route.prefix_len() > 0 {
        message
            .attributes
            .push(RouteAttribute::Destination(destination));
    }
    message.attributes.push(RouteAttribute::Oif(index));
    match gateway {
        Some(IpAddr::V4(v4)) => message
            .attributes
            .push(RouteAttribute::Gateway(RouteAddress::Inet(v4))),
        Some(IpAddr::V6(v6)) => message
            .attributes
            .push(RouteAttribute::Gateway(RouteAddress::Inet6(v6))),
        None => {}
    }
    message
}

/// `RTM_NEWRULE` / `RTM_DELRULE` body for `rule`.
fn rule_message(rule: &PolicyRule) -> RuleMessage {
    let mut message = RuleMessage::default();
    message.header.family = if rule.ipv6 {
        AddressFamily::Inet6
    } else {
        AddressFamily::Inet
    };
    message
        .attributes
        .push(RuleAttribute::Priority(rule.priority));
    if let Some(mark) = rule.mark {
        message.attributes.push(RuleAttribute::FwMark(mark));
        message.attributes.push(RuleAttribute::FwMask(u32::MAX));
    }
    if let Some(to) = rule.to {
        message.header.dst_len = to.prefix_len();
        message
            .attributes
            .push(RuleAttribute::Destination(to.network()));
    }
    match rule.action {
        RuleAction::Lookup {
            table,
            suppress_prefix_len,
        } => {
            message.header.action = KernelAction::ToTable;
            message.header.table = table_byte(table);
            message.attributes.push(RuleAttribute::Table(table));
            if let Some(len) = suppress_prefix_len {
                message
                    .attributes
                    .push(RuleAttribute::SuppressPrefixLen(len));
            }
        }
        RuleAction::Unreachable => message.header.action = KernelAction::Unreachable,
    }
    message
}

/// `RTM_NEWQDISC` for a root `noqueue` on interface `index`.
fn noqueue_message(index: u32) -> io::Result<TcMessage> {
    let index = i32::try_from(index)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "interface index out of range"))?;
    let mut message = TcMessage::with_index(index);
    message.header.parent = TcHandle::ROOT;
    message
        .attributes
        .push(TcAttribute::Kind("noqueue".to_owned()));
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_the_noqueue_request() {
        let message = noqueue_message(7).unwrap();
        assert_eq!(message.header.index, 7);
        assert_eq!(message.header.parent, TcHandle::ROOT);
        assert_eq!(message.header.handle, TcHandle::UNSPEC);
        assert_eq!(
            message.attributes,
            vec![TcAttribute::Kind("noqueue".to_owned())]
        );
        assert!(noqueue_message(u32::MAX).is_err());
    }

    #[test]
    fn builds_address_and_route_messages() {
        let v6 = address_message(3, "fd00::7/128".parse().unwrap());
        assert_eq!(v6.header.family, AddressFamily::Inet6);
        assert!(
            v6.attributes
                .contains(&AddressAttribute::Flags(AddressFlags::Nodad))
        );

        let v4 = address_message(3, "100.64.0.7/10".parse().unwrap());
        assert!(v4.attributes.contains(&AddressAttribute::Broadcast(
            "100.127.255.255".parse().unwrap()
        )));

        let route = route_message(3, "100.64.0.0/10".parse().unwrap(), None);
        assert_eq!(route.header.destination_prefix_length, 10);
        assert!(route.attributes.contains(&RouteAttribute::Oif(3)));
        let default = route_message(3, "::/0".parse().unwrap(), None);
        assert!(
            !default
                .attributes
                .iter()
                .any(|a| matches!(a, RouteAttribute::Destination(_)))
        );
        assert_eq!(errno_error(libc::ENODEV).kind(), io::ErrorKind::NotFound);

        let gateway: IpAddr = "192.0.2.1".parse().unwrap();
        let via = route_message(2, "198.51.100.7/32".parse().unwrap(), Some(gateway));
        assert!(
            via.attributes
                .contains(&RouteAttribute::Gateway(RouteAddress::Inet(
                    "192.0.2.1".parse().unwrap()
                )))
        );
        let mut default = route_message(2, "0.0.0.0/0".parse().unwrap(), Some(gateway));
        default.attributes.push(RouteAttribute::Priority(600));
        assert_eq!(
            default_route(&default),
            Some(DefaultRoute {
                index: 2,
                gateway: Some(gateway),
                metric: 600
            })
        );
        assert_eq!(default_route(&via), None);
        assert_ne!(errno_error(libc::EPERM).kind(), io::ErrorKind::NotFound);

        let side = route_message_in(0x6973, 2, "0.0.0.0/0".parse().unwrap(), Some(gateway));
        assert_eq!(side.header.table, RouteHeader::RT_TABLE_UNSPEC);
        assert_eq!(route_table(&side), 0x6973);
        assert_eq!(default_route(&side), None);
        let small = route_message_in(100, 2, "::/0".parse().unwrap(), None);
        assert_eq!(small.header.table, 100);
        assert_eq!(route_table(&small), 100);
    }

    #[test]
    fn builds_policy_rules() {
        let lookup = rule_message(&PolicyRule {
            ipv6: true,
            priority: 5100,
            mark: Some(0x6973_7670),
            to: None,
            action: RuleAction::Lookup {
                table: MAIN_TABLE,
                suppress_prefix_len: Some(1),
            },
        });
        assert_eq!(lookup.header.family, AddressFamily::Inet6);
        assert_eq!(lookup.header.action, KernelAction::ToTable);
        assert_eq!(lookup.header.table, RouteHeader::RT_TABLE_MAIN);
        for attribute in [
            RuleAttribute::Priority(5100),
            RuleAttribute::FwMark(0x6973_7670),
            RuleAttribute::FwMask(u32::MAX),
            RuleAttribute::Table(MAIN_TABLE),
            RuleAttribute::SuppressPrefixLen(1),
        ] {
            assert!(lookup.attributes.contains(&attribute), "{attribute:?}");
        }
        let unreachable = rule_message(&PolicyRule {
            ipv6: false,
            priority: 5102,
            mark: None,
            to: Some("10.9.8.7/8".parse().unwrap()),
            action: RuleAction::Unreachable,
        });
        assert_eq!(unreachable.header.family, AddressFamily::Inet);
        assert_eq!(unreachable.header.action, KernelAction::Unreachable);
        assert_eq!(unreachable.header.dst_len, 8);
        assert!(
            unreachable
                .attributes
                .contains(&RuleAttribute::Destination("10.0.0.0".parse().unwrap()))
        );
        assert!(
            !unreachable
                .attributes
                .iter()
                .any(|a| matches!(a, RuleAttribute::Table(_)))
        );
    }
}
