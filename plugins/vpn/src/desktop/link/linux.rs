//! Linux: link up through `SIOCSIFFLAGS`, addresses and routes over a
//! blocking rtnetlink socket (the kernel acknowledges each request
//! inline). IPv6 addresses carry `IFA_F_NODAD`; routes go to the main
//! table with the interface as output.

use std::io;
use std::net::IpAddr;

use netlink_packet_core::{
    NLM_F_ACK, NLM_F_CREATE, NLM_F_REPLACE, NLM_F_REQUEST, NetlinkMessage, NetlinkPayload,
};
use netlink_packet_route::address::{AddressAttribute, AddressFlags, AddressMessage};
use netlink_packet_route::route::{
    RouteAddress, RouteAttribute, RouteHeader, RouteMessage, RouteProtocol, RouteScope, RouteType,
};
use netlink_packet_route::{AddressFamily, RouteNetlinkMessage};
use netlink_sys::protocols::NETLINK_ROUTE;
use netlink_sys::{Socket, SocketAddr};

pub(super) use crate::desktop::tun::unix::set_up as link_up;
use crate::desktop::{Interface, IpPrefix};

/// A connected rtnetlink socket.
#[derive(Debug)]
pub(super) struct Backend {
    socket: Socket,
    sequence: u32,
}

impl Backend {
    pub(super) fn open() -> io::Result<Self> {
        let mut socket = Socket::new(NETLINK_ROUTE)?;
        socket.bind_auto()?;
        socket.connect(&SocketAddr::new(0, 0))?;
        Ok(Self {
            socket,
            sequence: 0,
        })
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

    pub(super) fn add_route(&mut self, interface: &Interface, route: IpPrefix) -> io::Result<()> {
        self.request(
            RouteNetlinkMessage::NewRoute(route_message(interface.index(), route)),
            NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE | NLM_F_REPLACE,
        )
    }

    pub(super) fn remove_route(
        &mut self,
        interface: &Interface,
        route: IpPrefix,
    ) -> io::Result<()> {
        self.request(
            RouteNetlinkMessage::DelRoute(route_message(interface.index(), route)),
            NLM_F_REQUEST | NLM_F_ACK,
        )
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

/// `RTM_NEWROUTE` / `RTM_DELROUTE` body: `route` through interface
/// `index` in the main table.
fn route_message(index: u32, route: IpPrefix) -> RouteMessage {
    let mut message = RouteMessage::default();
    message.header.table = RouteHeader::RT_TABLE_MAIN;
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
    message
}

#[cfg(test)]
mod tests {
    use super::*;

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

        let route = route_message(3, "100.64.0.0/10".parse().unwrap());
        assert_eq!(route.header.destination_prefix_length, 10);
        assert!(route.attributes.contains(&RouteAttribute::Oif(3)));
        let default = route_message(3, "::/0".parse().unwrap());
        assert!(
            !default
                .attributes
                .iter()
                .any(|a| matches!(a, RouteAttribute::Destination(_)))
        );
        assert_eq!(errno_error(libc::ENODEV).kind(), io::ErrorKind::NotFound);
        assert_ne!(errno_error(libc::EPERM).kind(), io::ErrorKind::NotFound);
    }
}
