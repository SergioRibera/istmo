//! macOS: link up through `SIOCSIFFLAGS`, addresses through
//! `SIOCAIFADDR` / `SIOCAIFADDR_IN6` (no DAD, infinite lifetimes) and
//! routes over a `PF_ROUTE` socket with the interface's link address as
//! gateway. A default route (`/0`) is installed as the two halves (`/1`)
//! so the system's own default route stays in place underneath.

use std::io;
use std::net::IpAddr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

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

/// The prefixes a route is installed as: `/0` becomes two `/1` halves.
fn installed(route: IpPrefix) -> Vec<IpPrefix> {
    if !route.is_default() {
        return vec![route];
    }
    let halves: [&str; 2] = if route.is_ipv6() {
        ["::/1", "8000::/1"]
    } else {
        ["0.0.0.0/1", "128.0.0.0/1"]
    };
    halves.iter().filter_map(|half| half.parse().ok()).collect()
}

impl Backend {
    pub(super) fn open() -> io::Result<Self> {
        // SAFETY: plain socket creation; the result is checked.
        let fd = unsafe { libc::socket(libc::PF_ROUTE, libc::SOCK_RAW, libc::AF_UNSPEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` was just returned by `socket` and is owned by nobody else.
        let routes = unsafe { OwnedFd::from_raw_fd(fd) };
        crate::desktop::tun::unix::set_cloexec(&routes)?;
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

    pub(super) fn add_route(&mut self, interface: &Interface, route: IpPrefix) -> io::Result<()> {
        for prefix in installed(route) {
            match self.send(RTM_ADD, interface, prefix) {
                // Replace an existing route, as Linux's NLM_F_REPLACE does.
                Err(error) if error.raw_os_error() == Some(libc::EEXIST) => {
                    let _ = self.send(RTM_DELETE, interface, prefix);
                    self.send(RTM_ADD, interface, prefix)?;
                }
                other => other?,
            }
        }
        Ok(())
    }

    pub(super) fn remove_route(
        &mut self,
        interface: &Interface,
        route: IpPrefix,
    ) -> io::Result<()> {
        let mut result = Ok(());
        for prefix in installed(route) {
            if let Err(error) = self.send(RTM_DELETE, interface, prefix).map_err(gone) {
                result = Err(error);
            }
        }
        result
    }

    fn send(&mut self, kind: u8, interface: &Interface, route: IpPrefix) -> io::Result<()> {
        self.sequence = self.sequence.wrapping_add(1);
        let index = u16::try_from(interface.index()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "interface index too large")
        })?;
        // SAFETY: getpid has no preconditions.
        let pid = unsafe { libc::getpid() };
        let message = darwin_msg::route_message(kind, self.sequence, pid, index, route);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_routes_become_halves() {
        assert_eq!(installed("0.0.0.0/0".parse().unwrap()).len(), 2);
        assert_eq!(
            installed("::/0".parse().unwrap())[1].to_string(),
            "8000::/1"
        );
        assert_eq!(installed("10.0.0.0/8".parse().unwrap()).len(), 1);
    }
}
