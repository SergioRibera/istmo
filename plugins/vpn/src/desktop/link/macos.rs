//! macOS: link up through `SIOCSIFFLAGS`, addresses through
//! `SIOCAIFADDR` / `SIOCAIFADDR_IN6` (no DAD, infinite lifetimes) and
//! routes over a `PF_ROUTE` socket, with the interface's link address or a
//! router as gateway.

use std::io;
use std::net::IpAddr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use super::DefaultRoute;
use super::darwin_msg::{
    self, RTM_ADD, RTM_DELETE, SIOCAIFADDR, SIOCAIFADDR_IN6, SIOCDIFADDR, SIOCDIFADDR_IN6,
};
use crate::desktop::tun::unix::control_socket;
use crate::desktop::{Interface, IpPrefix};

pub(super) use crate::desktop::tun::unix::set_up as link_up;

/// A routing socket (write only) and a sequence counter.
#[derive(Debug)]
pub(super) struct Backend {
    routes: OwnedFd,
    sequence: i32,
}

/// `errno` values meaning "already gone".
fn gone(error: io::Error) -> io::Error {
    match error.raw_os_error() {
        Some(libc::ESRCH | libc::EADDRNOTAVAIL | libc::ENXIO | libc::ENOENT) => {
            io::Error::new(io::ErrorKind::NotFound, error)
        }
        _ => error,
    }
}

fn ioctl_bytes(family: libc::c_int, request: u64, bytes: &mut [u8]) -> io::Result<()> {
    let socket = control_socket(family)?;
    // SAFETY: `socket` is open and `bytes` is a live buffer of exactly the
    // size `request` encodes, laid out as the request's structure.
    let rc = unsafe {
        libc::ioctl(
            socket.as_raw_fd(),
            request as libc::c_ulong,
            bytes.as_mut_ptr(),
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

impl Backend {
    pub(super) fn open() -> io::Result<Self> {
        let routes = route_socket()?;
        // Replies and other processes' routing messages are not read.
        // SAFETY: `routes` is an open socket.
        unsafe { libc::shutdown(routes.as_raw_fd(), libc::SHUT_RD) };
        Ok(Self {
            routes,
            sequence: 0,
        })
    }

    #[expect(
        clippy::unused_self,
        clippy::needless_pass_by_ref_mut,
        reason = "same signature as the route methods, which use the socket"
    )]
    pub(super) fn add_address(
        &mut self,
        interface: &Interface,
        address: IpPrefix,
    ) -> io::Result<()> {
        match address.addr() {
            IpAddr::V4(v4) => {
                let mut request =
                    darwin_msg::ifaliasreq(interface.name(), v4, address.prefix_len());
                ioctl_bytes(libc::AF_INET, SIOCAIFADDR, &mut request)
            }
            IpAddr::V6(v6) => {
                let mut request =
                    darwin_msg::in6_aliasreq(interface.name(), v6, address.prefix_len());
                ioctl_bytes(libc::AF_INET6, SIOCAIFADDR_IN6, &mut request)
            }
        }
    }

    #[expect(
        clippy::unused_self,
        clippy::needless_pass_by_ref_mut,
        reason = "same signature as the route methods, which use the socket"
    )]
    pub(super) fn remove_address(
        &mut self,
        interface: &Interface,
        address: IpPrefix,
    ) -> io::Result<()> {
        match address.addr() {
            IpAddr::V4(v4) => {
                let mut request = darwin_msg::ifreq_addr(interface.name(), v4);
                ioctl_bytes(libc::AF_INET, SIOCDIFADDR, &mut request).map_err(gone)
            }
            IpAddr::V6(v6) => {
                let mut request = darwin_msg::in6_ifreq(interface.name(), v6);
                ioctl_bytes(libc::AF_INET6, SIOCDIFADDR_IN6, &mut request).map_err(gone)
            }
        }
    }

    pub(super) fn add_route(
        &mut self,
        interface: &Interface,
        route: IpPrefix,
        gateway: Option<IpAddr>,
    ) -> io::Result<()> {
        match self.send(RTM_ADD, interface, route, gateway) {
            // Replace an existing route, as Linux's NLM_F_REPLACE does.
            Err(error) if error.raw_os_error() == Some(libc::EEXIST) => {
                let _ = self.send(RTM_DELETE, interface, route, gateway);
                self.send(RTM_ADD, interface, route, gateway)
            }
            other => other,
        }
    }

    pub(super) fn remove_route(
        &mut self,
        interface: &Interface,
        route: IpPrefix,
        gateway: Option<IpAddr>,
    ) -> io::Result<()> {
        self.send(RTM_DELETE, interface, route, gateway)
            .map_err(gone)
    }

    /// The exact default route of one family (`RTM_GET` with a zero
    /// netmask), read on a socket of its own.
    pub(super) fn default_routes(&mut self, ipv6: bool) -> io::Result<Vec<DefaultRoute>> {
        self.sequence = self.sequence.wrapping_add(1);
        let socket = route_socket()?;
        let timeout = libc::timeval {
            tv_sec: 2,
            tv_usec: 0,
        };
        // SAFETY: `socket` is open and `timeout` a valid timeval of the
        // size given.
        unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                (&raw const timeout).cast(),
                libc::socklen_t::try_from(size_of::<libc::timeval>()).unwrap_or(0),
            );
        }
        // SAFETY: getpid has no preconditions.
        let pid = unsafe { libc::getpid() };
        let query = darwin_msg::default_route_query(self.sequence, pid, ipv6);
        // SAFETY: `socket` is open and `query` a complete message.
        let written =
            unsafe { libc::write(socket.as_raw_fd(), query.as_ptr().cast(), query.len()) };
        if written < 0 {
            let error = io::Error::last_os_error();
            // No default route of this family.
            if error.raw_os_error() == Some(libc::ESRCH) {
                return Ok(Vec::new());
            }
            return Err(error);
        }
        let mut buf = vec![0u8; 2048];
        loop {
            // SAFETY: `buf` is writable for its length.
            let read =
                unsafe { libc::read(socket.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            let Ok(read) = usize::try_from(read) else {
                return Err(io::Error::last_os_error());
            };
            let Some(reply) = darwin_msg::parse_reply(&buf[..read]) else {
                continue;
            };
            if reply.pid != pid || reply.seq != self.sequence || reply.kind != darwin_msg::RTM_GET {
                continue;
            }
            if reply.errno != 0 {
                return Ok(Vec::new());
            }
            return Ok(vec![DefaultRoute {
                index: u32::from(reply.index),
                gateway: reply.gateway,
                metric: 0,
            }]);
        }
    }

    fn send(
        &mut self,
        kind: u8,
        interface: &Interface,
        route: IpPrefix,
        gateway: Option<IpAddr>,
    ) -> io::Result<()> {
        self.sequence = self.sequence.wrapping_add(1);
        let index = u16::try_from(interface.index()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "interface index too large")
        })?;
        // SAFETY: getpid has no preconditions.
        let pid = unsafe { libc::getpid() };
        let message = darwin_msg::route_message(kind, self.sequence, pid, index, route, gateway);
        // SAFETY: `routes` is an open routing socket and `message` a
        // complete routing message of `message.len()` bytes.
        let written = unsafe {
            libc::write(
                self.routes.as_raw_fd(),
                message.as_ptr().cast(),
                message.len(),
            )
        };
        if written < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// A `PF_ROUTE` socket.
pub(crate) fn route_socket() -> io::Result<OwnedFd> {
    // SAFETY: plain socket creation; the result is checked.
    let fd = unsafe { libc::socket(libc::PF_ROUTE, libc::SOCK_RAW, libc::AF_UNSPEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` was just returned by `socket` and is owned by nobody else.
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    crate::desktop::tun::unix::set_cloexec(&socket)?;
    Ok(socket)
}
