//! `struct ifreq` helpers and the queue descriptor shared by Linux and
//! macOS.

use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use async_io::Async;

use crate::desktop::Interface;

/// `IFNAMSIZ`, including the terminating NUL.
pub(crate) const IFNAMSIZ: usize = 16;

/// Bytes of the `ifreq` union: 24 on Linux (`struct ifmap`), 16 on Darwin
/// (`struct sockaddr`).
#[cfg(target_os = "linux")]
const IFREQ_UNION: usize = 24;
#[cfg(target_os = "macos")]
const IFREQ_UNION: usize = 16;

/// `SIOCSIFMTU`: Linux `0x8922`, Darwin `_IOW('i', 52, struct ifreq)`.
#[cfg(target_os = "linux")]
const SIOCSIFMTU: libc::c_ulong = 0x8922;
#[cfg(target_os = "macos")]
const SIOCSIFMTU: libc::c_ulong = 0x8020_6934;
/// `SIOCGIFFLAGS` / `SIOCSIFFLAGS`.
#[cfg(target_os = "linux")]
const SIOCGIFFLAGS: libc::c_ulong = 0x8913;
#[cfg(target_os = "linux")]
const SIOCSIFFLAGS: libc::c_ulong = 0x8914;
#[cfg(target_os = "macos")]
const SIOCGIFFLAGS: libc::c_ulong = 0xc020_6911;
#[cfg(target_os = "macos")]
const SIOCSIFFLAGS: libc::c_ulong = 0x8020_6910;

/// `struct ifreq`: the name and the union, read and written as raw bytes.
#[repr(C)]
pub(crate) struct IfReq {
    pub(crate) name: [u8; IFNAMSIZ],
    pub(crate) data: [u8; IFREQ_UNION],
}

const _: () = assert!(size_of::<IfReq>() == IFNAMSIZ + IFREQ_UNION);

impl IfReq {
    /// A request for interface `name`.
    pub(crate) fn new(name: &str) -> io::Result<Self> {
        let bytes = name.as_bytes();
        if bytes.is_empty() || bytes.len() >= IFNAMSIZ || bytes.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid interface name {name:?}"),
            ));
        }
        let mut request = Self {
            name: [0; IFNAMSIZ],
            data: [0; IFREQ_UNION],
        };
        request.name[..bytes.len()].copy_from_slice(bytes);
        Ok(request)
    }

    /// The name the kernel left in the request.
    #[cfg(target_os = "linux")]
    pub(crate) fn name(&self) -> String {
        let len = self.name.iter().position(|&b| b == 0).unwrap_or(IFNAMSIZ);
        String::from_utf8_lossy(&self.name[..len]).into_owned()
    }

    fn set_int(&mut self, value: libc::c_int) {
        self.data[..size_of::<libc::c_int>()].copy_from_slice(&value.to_ne_bytes());
    }

    const fn short(&self) -> libc::c_short {
        libc::c_short::from_ne_bytes([self.data[0], self.data[1]])
    }

    fn set_short(&mut self, value: libc::c_short) {
        self.data[..2].copy_from_slice(&value.to_ne_bytes());
    }
}

/// An `AF_INET` datagram socket for interface ioctls.
pub(crate) fn control_socket(family: libc::c_int) -> io::Result<OwnedFd> {
    // SAFETY: plain socket creation; the result is checked before use.
    let fd = unsafe { libc::socket(family, libc::SOCK_DGRAM, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` was just returned by `socket` and is owned by nobody else.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    set_cloexec(&fd)?;
    Ok(fd)
}

/// Sets `FD_CLOEXEC` (Darwin has no `SOCK_CLOEXEC`).
pub(crate) fn set_cloexec(fd: &OwnedFd) -> io::Result<()> {
    // SAFETY: `fd` is open; F_SETFD takes an int argument.
    let rc = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Runs interface ioctl `request` with `ifreq` on `socket`.
pub(crate) fn ifreq_ioctl(
    socket: &OwnedFd,
    request: libc::c_ulong,
    ifreq: &mut IfReq,
) -> io::Result<()> {
    // SAFETY: `socket` is open and `ifreq` is a live `struct ifreq` of the
    // size every interface ioctl used here reads and writes.
    let rc = unsafe { libc::ioctl(socket.as_raw_fd(), request as _, &raw mut *ifreq) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Sets the MTU of interface `name`.
pub(crate) fn set_mtu(name: &str, mtu: u32) -> io::Result<()> {
    let socket = control_socket(libc::AF_INET)?;
    let mut ifreq = IfReq::new(name)?;
    let mtu = libc::c_int::try_from(mtu)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "MTU out of range"))?;
    ifreq.set_int(mtu);
    ifreq_ioctl(&socket, SIOCSIFMTU, &mut ifreq)
}

/// Sets `IFF_UP` on interface `name`.
pub(crate) fn set_up(name: &str) -> io::Result<()> {
    let socket = control_socket(libc::AF_INET)?;
    let mut ifreq = IfReq::new(name)?;
    ifreq_ioctl(&socket, SIOCGIFFLAGS, &mut ifreq)?;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "IFF_UP is bit 0; ifr_flags is a short"
    )]
    let up = libc::IFF_UP as libc::c_short;
    let flags = ifreq.short() | up;
    ifreq.set_short(flags);
    ifreq_ioctl(&socket, SIOCSIFFLAGS, &mut ifreq)
}

/// The interface named `name`.
pub(crate) fn lookup_interface(name: &str) -> io::Result<Interface> {
    let c_name = CString::new(name)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in interface name"))?;
    // SAFETY: `c_name` is a valid NUL-terminated string for the call.
    let index = unsafe { libc::if_nametoindex(c_name.as_ptr()) };
    if index == 0 {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no interface named {name}"),
        ));
    }
    Ok(Interface {
        name: name.to_owned(),
        index,
    })
}

/// The interface with index `index`.
pub(crate) fn interface_by_index(index: u32) -> io::Result<Interface> {
    let mut name = [0 as libc::c_char; libc::IF_NAMESIZE];
    // SAFETY: `name` holds IF_NAMESIZE bytes, as if_indextoname requires.
    let found = unsafe { libc::if_indextoname(index, name.as_mut_ptr()) };
    if found.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no interface with index {index}"),
        ));
    }
    // SAFETY: on success the buffer holds a NUL-terminated name.
    let name = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) };
    Ok(Interface {
        name: name.to_string_lossy().into_owned(),
        index,
    })
}

/// A queue's non-blocking descriptor, registered with `async-io`'s reactor
/// only when a queue method first has to wait. Callers that wait on their
/// own reactor (the descriptor through `AsFd`, then `try_recv` /
/// `try_send`, or the tokio integration) never start the `async-io`
/// thread.
pub(crate) struct QueueFd {
    file: Arc<File>,
    reactor: OnceLock<Async<Arc<File>>>,
    /// Serializes the registration: a descriptor can be added to the
    /// reactor's poller once.
    register: Mutex<()>,
}

impl QueueFd {
    /// Takes `file`, which must already be in non-blocking mode.
    pub(crate) fn new(file: File) -> Self {
        Self {
            file: Arc::new(file),
            reactor: OnceLock::new(),
            register: Mutex::new(()),
        }
    }

    /// The descriptor, for non-blocking reads and writes.
    pub(crate) fn file(&self) -> &File {
        &self.file
    }

    /// The `async-io` registration, made on first use.
    pub(crate) fn reactor(&self) -> io::Result<&Async<Arc<File>>> {
        if let Some(registered) = self.reactor.get() {
            return Ok(registered);
        }
        let _guard = self.register.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(registered) = self.reactor.get() {
            return Ok(registered);
        }
        let registered = Async::new(Arc::clone(&self.file))?;
        Ok(self.reactor.get_or_init(|| registered))
    }
}

impl AsFd for QueueFd {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}
