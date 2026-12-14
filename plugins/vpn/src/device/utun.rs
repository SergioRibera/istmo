//! Finding the `utun` socket `NetworkExtension` opened for a packet tunnel
//! provider.
//!
//! A `utun` interface is a `PF_SYSTEM` socket connected to the kernel
//! control `com.apple.net.utun_control`. The provider process holds
//! exactly one once `setTunnelNetworkSettings` completed; its peer address
//! carries the control id, which `CTLIOCGINFO` resolves from the name.

use std::mem;
use std::os::fd::RawFd;

/// Highest descriptor scanned. `NetworkExtension` opens the `utun` early in
/// the provider's life, so it sits far below this.
const MAX_SCANNED_FD: RawFd = 1024;

const UTUN_CONTROL_NAME: &[u8] = b"com.apple.net.utun_control";

// `<sys/kern_control.h>` / `<sys/sys_domain.h>`. The `libc` crate exposes
// these on macOS only; the layout and values are the same on iOS and tvOS.
const SYSPROTO_CONTROL: libc::c_int = 2;
const AF_SYS_CONTROL: u16 = 2;
/// `_IOWR('N', 3, struct ctl_info)`.
const CTLIOCGINFO: libc::c_ulong = 0xc064_4e03;
const MAX_KCTL_NAME: usize = 96;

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

/// The provider's `utun` descriptor, or `None` when the process holds no
/// `utun` socket (not inside a provider, or settings not applied yet).
pub(super) fn find_provider_utun() -> Option<RawFd> {
    let ctl_id = utun_control_id()?;
    (0..=MAX_SCANNED_FD).find(|&fd| is_utun_peer(fd, ctl_id))
}

/// Kernel control id of `com.apple.net.utun_control`.
fn utun_control_id() -> Option<u32> {
    // SAFETY: plain socket creation; the result is checked below.
    let probe = unsafe { libc::socket(libc::PF_SYSTEM, libc::SOCK_DGRAM, SYSPROTO_CONTROL) };
    if probe < 0 {
        return None;
    }
    let mut info = CtlInfo {
        ctl_id: 0,
        ctl_name: [0; MAX_KCTL_NAME],
    };
    for (dst, src) in info.ctl_name.iter_mut().zip(UTUN_CONTROL_NAME) {
        *dst = src.cast_signed();
    }
    // SAFETY: `probe` is an open `PF_SYSTEM` socket and `info` a
    // `struct ctl_info` (same layout) the kernel fills in place, as
    // `CTLIOCGINFO` expects.
    let found = unsafe { libc::ioctl(probe, CTLIOCGINFO, &raw mut info) } == 0;
    // SAFETY: `probe` was opened above and is closed exactly once.
    unsafe { libc::close(probe) };
    found.then_some(info.ctl_id)
}

/// Whether `fd` is a socket connected to the `ctl_id` kernel control.
fn is_utun_peer(fd: RawFd, ctl_id: u32) -> bool {
    let mut addr = SockaddrCtl {
        sc_len: 0,
        sc_family: 0,
        ss_sysaddr: 0,
        sc_id: 0,
        sc_unit: 0,
        sc_reserved: [0; 5],
    };
    let Ok(mut len) = libc::socklen_t::try_from(mem::size_of::<SockaddrCtl>()) else {
        return false;
    };
    // SAFETY: `addr` is writable for `len` bytes; `getpeername` on a
    // descriptor that is closed or not a socket fails without writing.
    let connected =
        unsafe { libc::getpeername(fd, (&raw mut addr).cast::<libc::sockaddr>(), &raw mut len) }
            == 0;
    connected
        && i32::from(addr.sc_family) == libc::AF_SYSTEM
        && addr.ss_sysaddr == AF_SYS_CONTROL
        && addr.sc_id == ctl_id
}
