//! rtnetlink multicast: links, addresses and routes of both families.

use std::io;

use async_io::Async;
use netlink_sys::protocols::NETLINK_ROUTE;
use netlink_sys::{Socket, SocketAddr};

/// `RTMGRP_*` groups of interest.
const GROUPS: u32 = (libc::RTMGRP_LINK
    | libc::RTMGRP_IPV4_IFADDR
    | libc::RTMGRP_IPV6_IFADDR
    | libc::RTMGRP_IPV4_ROUTE
    | libc::RTMGRP_IPV6_ROUTE)
    .cast_unsigned();

pub(super) struct Monitor {
    socket: Async<Socket>,
    buf: Vec<u8>,
}

impl Monitor {
    pub(super) fn new() -> io::Result<Self> {
        let mut socket = Socket::new(NETLINK_ROUTE)?;
        socket.bind(&SocketAddr::new(0, GROUPS))?;
        Ok(Self {
            socket: Async::new(socket)?,
            buf: Vec::with_capacity(64 * 1024),
        })
    }

    pub(super) async fn changed(&mut self) -> io::Result<()> {
        let buf = &mut self.buf;
        buf.clear();
        self.socket
            .read_with(|socket| socket.recv(&mut *buf, 0))
            .await?;
        // Drain the rest of the burst without waiting.
        loop {
            self.buf.clear();
            match self
                .socket
                .get_ref()
                .recv(&mut self.buf, libc::MSG_DONTWAIT)
            {
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                // A full receive buffer dropped messages: still a change.
                Err(error) if error.raw_os_error() == Some(libc::ENOBUFS) => return Ok(()),
                Err(error) => return Err(error),
            }
        }
    }
}
