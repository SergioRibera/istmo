//! macOS `utun`: a `PF_SYSTEM` datagram socket connected to the kernel
//! control `com.apple.net.utun_control`. Every packet crosses the socket
//! behind a 4-byte protocol family in network order (`AF_INET` 2,
//! `AF_INET6` 30), which the queue adds and strips so callers see bare IP
//! packets.

use std::fs::File;
use std::io::{self, IoSlice, IoSliceMut, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};

use super::unix::{IFNAMSIZ, QueueFd, set_cloexec, set_mtu};
use super::{Created, FrameFormat, Offloads, TunConfig, TunError};

pub(super) use super::unix::{interface_by_index, lookup_interface};

const UTUN_CONTROL_NAME: &[u8] = b"com.apple.net.utun_control";
/// `<sys/kern_control.h>` / `<net/if_utun.h>`.
const SYSPROTO_CONTROL: libc::c_int = 2;
const AF_SYS_CONTROL: u16 = 2;
const UTUN_OPT_IFNAME: libc::c_int = 2;
/// `_IOWR('N', 3, struct ctl_info)`.
const CTLIOCGINFO: libc::c_ulong = 0xc064_4e03;
const MAX_KCTL_NAME: usize = 96;
/// Frames on the socket carry this many bytes of protocol family first.
const AF_HEADER: usize = 4;
/// Slices of a vectored write kept on the stack.
const STACK_IOV: usize = 16;

#[repr(C)]
struct CtlInfo {
    ctl_id: u32,
    ctl_name: [libc::c_char; MAX_KCTL_NAME],
}

#[repr(C)]
struct SockaddrCtl {
    sc_len: libc::c_uchar,
    sc_family: libc::c_uchar,
    ss_sysaddr: u16,
    sc_id: u32,
    sc_unit: u32,
    sc_reserved: [u32; 5],
}

/// The `utun` socket.
pub(crate) struct Queue {
    fd: QueueFd,
}

/// The unit `utunN` asks for (`sc_unit` is N + 1; 0 lets the kernel pick).
fn requested_unit(name: Option<&str>) -> u32 {
    name.and_then(|n| n.strip_prefix("utun"))
        .and_then(|n| n.parse::<u32>().ok())
        .and_then(|n| n.checked_add(1))
        .unwrap_or(0)
}

pub(super) fn create(config: &TunConfig) -> Result<Created, TunError> {
    if config.queue_count().get() > 1 {
        tracing::debug!("utun has one queue per interface; opening one");
    }
    // SAFETY: plain socket creation; the result is checked below.
    let raw = unsafe { libc::socket(libc::PF_SYSTEM, libc::SOCK_DGRAM, SYSPROTO_CONTROL) };
    if raw < 0 {
        return Err(TunError::os(
            "socket(PF_SYSTEM)",
            io::Error::last_os_error(),
        ));
    }
    // SAFETY: `raw` was just returned by `socket` and is owned by nobody else.
    let socket = unsafe { OwnedFd::from_raw_fd(raw) };
    set_cloexec(&socket).map_err(|source| TunError::os("FD_CLOEXEC", source))?;

    let mut info = CtlInfo {
        ctl_id: 0,
        ctl_name: [0; MAX_KCTL_NAME],
    };
    for (dst, src) in info.ctl_name.iter_mut().zip(UTUN_CONTROL_NAME) {
        *dst = src.cast_signed();
    }
    // SAFETY: `socket` is an open `PF_SYSTEM` socket and `info` a live
    // `struct ctl_info` the kernel fills in place.
    if unsafe { libc::ioctl(socket.as_raw_fd(), CTLIOCGINFO, &raw mut info) } < 0 {
        return Err(TunError::os("CTLIOCGINFO", io::Error::last_os_error()));
    }

    let address = SockaddrCtl {
        sc_len: u8::try_from(size_of::<SockaddrCtl>()).unwrap_or(u8::MAX),
        sc_family: u8::try_from(libc::AF_SYSTEM).unwrap_or(u8::MAX),
        ss_sysaddr: AF_SYS_CONTROL,
        sc_id: info.ctl_id,
        sc_unit: requested_unit(config.name_hint()),
        sc_reserved: [0; 5],
    };
    let len = libc::socklen_t::try_from(size_of::<SockaddrCtl>()).unwrap_or(0);
    // SAFETY: `address` is a valid `struct sockaddr_ctl` of `len` bytes.
    let rc = unsafe {
        libc::connect(
            socket.as_raw_fd(),
            (&raw const address).cast::<libc::sockaddr>(),
            len,
        )
    };
    if rc < 0 {
        return Err(TunError::os(
            "connect utun control",
            io::Error::last_os_error(),
        ));
    }

    let mut name = [0u8; IFNAMSIZ];
    let mut name_len = libc::socklen_t::try_from(IFNAMSIZ).unwrap_or(0);
    // SAFETY: `name` is writable for `name_len` bytes; the kernel writes
    // the NUL-terminated interface name and its length.
    let rc = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            SYSPROTO_CONTROL,
            UTUN_OPT_IFNAME,
            name.as_mut_ptr().cast(),
            &raw mut name_len,
        )
    };
    if rc < 0 {
        return Err(TunError::os("UTUN_OPT_IFNAME", io::Error::last_os_error()));
    }
    let end = name.iter().position(|&b| b == 0).unwrap_or(IFNAMSIZ);
    let name = String::from_utf8_lossy(&name[..end]).into_owned();

    set_mtu(&name, config.mtu_value()).map_err(|source| TunError::os("SIOCSIFMTU", source))?;
    let interface =
        lookup_interface(&name).map_err(|source| TunError::os("if_nametoindex", source))?;
    set_nonblocking(&socket).map_err(|source| TunError::os("O_NONBLOCK", source))?;
    Ok(Created {
        interface,
        offloads: Offloads::default(),
        format: FrameFormat::Ip,
        qdisc_replaced: false,
        queues: vec![Queue {
            fd: QueueFd::new(File::from(socket)),
        }],
    })
}

/// The protocol family header for an IP packet starting with `first`.
fn af_header(first: Option<u8>) -> [u8; AF_HEADER] {
    let family = match first.map(|b| b >> 4) {
        Some(6) => libc::AF_INET6,
        _ => libc::AF_INET,
    };
    u32::try_from(family).unwrap_or(2).to_be_bytes()
}

/// The first byte of a frame given as slices.
fn first_byte(frame: &[IoSlice<'_>]) -> Option<u8> {
    frame.iter().find_map(|slice| slice.first().copied())
}

impl Queue {
    pub(super) async fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.fd.reactor()?.read_with(|_| self.read_now(buf)).await
    }

    /// One frame, or [`io::ErrorKind::WouldBlock`] when none is queued.
    pub(super) fn read_now(&self, buf: &mut [u8]) -> io::Result<usize> {
        read_frame(self.fd.file(), buf)
    }

    pub(super) async fn send_vectored(&self, frame: &[IoSlice<'_>]) -> io::Result<()> {
        self.fd
            .reactor()?
            .write_with(|_| self.write_now(frame))
            .await
    }

    /// Writes one frame behind its family header, or fails with
    /// [`io::ErrorKind::WouldBlock`] when the socket cannot take it now.
    pub(super) fn write_now(&self, frame: &[IoSlice<'_>]) -> io::Result<()> {
        let header = af_header(first_byte(frame));
        let mut file = self.fd.file();
        if frame.len() < STACK_IOV {
            let mut iov = [IoSlice::new(&[]); STACK_IOV];
            iov[0] = IoSlice::new(&header);
            iov[1..=frame.len()].copy_from_slice(frame);
            file.write_vectored(&iov[..=frame.len()]).map(drop)
        } else {
            let iov: Vec<IoSlice<'_>> = std::iter::once(IoSlice::new(&header))
                .chain(frame.iter().copied())
                .collect();
            file.write_vectored(&iov).map(drop)
        }
    }

    pub(super) fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

/// Sets `O_NONBLOCK`, keeping the other status flags.
fn set_nonblocking(fd: &OwnedFd) -> io::Result<()> {
    // SAFETY: `fd` is open; F_GETFL takes no argument.
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is open; F_SETFL takes an int argument.
    let rc = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn read_frame(mut file: &File, buf: &mut [u8]) -> io::Result<usize> {
    let mut header = [0u8; AF_HEADER];
    let read = file.read_vectored(&mut [IoSliceMut::new(&mut header), IoSliceMut::new(buf)])?;
    Ok(read.saturating_sub(AF_HEADER))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_and_family_header() {
        assert_eq!(requested_unit(Some("utun7")), 8);
        assert_eq!(requested_unit(Some("acme0")), 0);
        assert_eq!(requested_unit(None), 0);
        assert_eq!(af_header(Some(0x45)), [0, 0, 0, 2]);
        assert_eq!(af_header(Some(0x60)), [0, 0, 0, 30]);
    }
}
