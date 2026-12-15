//! Reading and writing packets on a [`TunDevice`], as bare IP whatever its
//! [`Framing`].

use std::io;
use std::os::fd::{AsRawFd, RawFd};

use super::{Framing, TunDevice};

/// Bytes of the protocol family prefix of [`Framing::AfPrefixed`].
const AF_PREFIX: usize = 4;

impl TunDevice {
    /// Switches the descriptor to non-blocking (or back).
    ///
    /// Android hands out a non-blocking descriptor unless
    /// `TunnelConfig` asked for a blocking one, and the iOS `packetFlow`
    /// bridge is non-blocking; the iOS provider's `utun` is in whatever
    /// mode `NetworkExtension` left it.
    ///
    /// # Errors
    ///
    /// `fcntl` failed (the descriptor is closed).
    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        let fd = self.as_raw_fd();
        // SAFETY: `fd` is open for as long as `self` lives (owned, or the
        // provider's `utun` kept open while the tunnel runs); F_GETFL takes
        // no argument.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        let wanted = if nonblocking {
            flags | libc::O_NONBLOCK
        } else {
            flags & !libc::O_NONBLOCK
        };
        if wanted == flags {
            return Ok(());
        }
        // SAFETY: as above; F_SETFL takes an int argument.
        if unsafe { libc::fcntl(fd, libc::F_SETFL, wanted) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Reads one packet as a bare IP packet into `buf` and returns its
    /// length. The 4-byte family prefix of [`Framing::AfPrefixed`] is
    /// stripped. A packet longer than `buf` is truncated, so give it the
    /// tunnel's MTU at least.
    ///
    /// On a non-blocking descriptor ([`TunDevice::set_nonblocking`])
    /// `Ok(None)` means no packet is queued; on a blocking one this waits.
    ///
    /// # Errors
    ///
    /// The descriptor failed or the tunnel was torn down.
    pub fn try_recv(&self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        would_block_to_none(self.recv_now(buf))
    }

    /// Writes one bare IP packet. For [`Framing::AfPrefixed`] the family
    /// prefix (`AF_INET` / `AF_INET6` of the target) is derived from the
    /// version nibble and written in the same call.
    ///
    /// On a non-blocking descriptor `Ok(false)` means it cannot take the
    /// packet now; retry when it is writable.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] when `packet` is neither IPv4 nor
    /// IPv6 (nothing is written); otherwise the OS refused the packet or
    /// the descriptor failed.
    pub fn try_send(&self, packet: &[u8]) -> io::Result<bool> {
        would_block_to_none(self.send_now(packet)).map(|sent| sent.is_some())
    }

    /// One packet, or [`io::ErrorKind::WouldBlock`] when none is queued.
    pub(super) fn recv_now(&self, buf: &mut [u8]) -> io::Result<usize> {
        let fd = self.as_raw_fd();
        match self.framing {
            Framing::RawIp => retry_interrupted(|| {
                // SAFETY: `fd` is open (see `set_nonblocking`) and `buf` is
                // writable for `buf.len()` bytes.
                unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) }
            }),
            Framing::AfPrefixed => {
                let mut prefix = [0u8; AF_PREFIX];
                let iov = [iovec_mut(&mut prefix), iovec_mut(buf)];
                let read = readv(fd, &iov)?;
                Ok(read.saturating_sub(AF_PREFIX))
            }
        }
    }

    /// Writes one packet, or fails with [`io::ErrorKind::WouldBlock`] when
    /// the descriptor cannot take it now.
    pub(super) fn send_now(&self, packet: &[u8]) -> io::Result<()> {
        let family = family_of(packet)?;
        let fd = self.as_raw_fd();
        let (written, expected) = match self.framing {
            Framing::RawIp => {
                let written = retry_interrupted(|| {
                    // SAFETY: `fd` is open (see `set_nonblocking`) and
                    // `packet` is readable for `packet.len()` bytes.
                    unsafe { libc::write(fd, packet.as_ptr().cast(), packet.len()) }
                })?;
                (written, packet.len())
            }
            Framing::AfPrefixed => {
                let prefix = family.cast_unsigned().to_be_bytes();
                let iov = [iovec(&prefix), iovec(packet)];
                (writev(fd, &iov)?, AF_PREFIX + packet.len())
            }
        };
        if written != expected {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                format!("tunnel took {written} of {expected} bytes"),
            ));
        }
        Ok(())
    }
}

/// `AF_INET` or `AF_INET6` for the IP version in the first nibble.
fn family_of(packet: &[u8]) -> io::Result<libc::c_int> {
    match packet.first().map(|byte| byte >> 4) {
        Some(4) => Ok(libc::AF_INET),
        Some(6) => Ok(libc::AF_INET6),
        Some(version) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("not an IP packet (version {version})"),
        )),
        None => Err(io::Error::new(io::ErrorKind::InvalidInput, "empty packet")),
    }
}

/// An `iovec` the kernel only reads from.
const fn iovec(bytes: &[u8]) -> libc::iovec {
    libc::iovec {
        // `writev` never writes through it; the field is `*mut` in C.
        iov_base: bytes.as_ptr().cast_mut().cast(),
        iov_len: bytes.len(),
    }
}

/// An `iovec` the kernel writes into.
const fn iovec_mut(bytes: &mut [u8]) -> libc::iovec {
    libc::iovec {
        iov_base: bytes.as_mut_ptr().cast(),
        iov_len: bytes.len(),
    }
}

fn readv(fd: RawFd, iov: &[libc::iovec; 2]) -> io::Result<usize> {
    retry_interrupted(|| {
        // SAFETY: `fd` is open (see `TunDevice::set_nonblocking`); both
        // entries point to live, writable buffers of their lengths, which
        // the caller keeps borrowed for the call.
        unsafe { libc::readv(fd, iov.as_ptr(), 2) }
    })
}

fn writev(fd: RawFd, iov: &[libc::iovec; 2]) -> io::Result<usize> {
    retry_interrupted(|| {
        // SAFETY: `fd` is open (see `TunDevice::set_nonblocking`); both
        // entries point to live buffers of their lengths, which the caller
        // keeps borrowed for the call and the kernel only reads.
        unsafe { libc::writev(fd, iov.as_ptr(), 2) }
    })
}

/// Runs `call` until it is not interrupted by a signal, turning a negative
/// result into the OS error.
fn retry_interrupted(mut call: impl FnMut() -> isize) -> io::Result<usize> {
    loop {
        if let Ok(done) = usize::try_from(call()) {
            return Ok(done);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

fn would_block_to_none<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(done) => Ok(Some(done)),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixDatagram;

    use super::*;

    const V4: [u8; 20] = [
        0x45, 0, 0, 20, 0, 0, 0x40, 0, 64, 17, 0, 0, 10, 0, 0, 1, 10, 0, 0, 2,
    ];
    const V6: [u8; 40] = {
        let mut packet = [0u8; 40];
        packet[0] = 0x60;
        packet[6] = 17;
        packet[7] = 64;
        packet
    };

    /// A device over one end of a datagram socket pair, and the other end
    /// as the kernel side of the tunnel.
    fn pair(framing: Framing) -> (TunDevice, UnixDatagram) {
        let (ours, kernel) = UnixDatagram::pair().unwrap();
        ours.set_nonblocking(true).unwrap();
        let device = TunDevice::from_owned(OwnedFd::from(ours), framing);
        (device, kernel)
    }

    fn prefix(family: libc::c_int) -> [u8; 4] {
        family.cast_unsigned().to_be_bytes()
    }

    #[test]
    fn raw_ip_reads_and_writes_bare_packets() {
        let (device, kernel) = pair(Framing::RawIp);
        let mut buf = [0u8; 1500];
        assert_eq!(device.try_recv(&mut buf).unwrap(), None);

        kernel.send(&V4).unwrap();
        kernel.send(&V6).unwrap();
        assert_eq!(device.try_recv(&mut buf).unwrap(), Some(V4.len()));
        assert_eq!(buf[..V4.len()], V4);
        assert_eq!(device.try_recv(&mut buf).unwrap(), Some(V6.len()));
        assert_eq!(buf[..V6.len()], V6);

        assert!(device.try_send(&V6).unwrap());
        let mut out = [0u8; 1500];
        assert_eq!(kernel.recv(&mut out).unwrap(), V6.len());
        assert_eq!(out[..V6.len()], V6);
    }

    #[test]
    fn af_prefixed_strips_and_adds_the_family() {
        let (device, kernel) = pair(Framing::AfPrefixed);
        let mut buf = [0u8; 1500];
        assert_eq!(device.try_recv(&mut buf).unwrap(), None);

        for (packet, family) in [(&V4[..], libc::AF_INET), (&V6[..], libc::AF_INET6)] {
            let mut frame = prefix(family).to_vec();
            frame.extend_from_slice(packet);
            kernel.send(&frame).unwrap();
            assert_eq!(device.try_recv(&mut buf).unwrap(), Some(packet.len()));
            assert_eq!(&buf[..packet.len()], packet);

            assert!(device.try_send(packet).unwrap());
            let mut out = [0u8; 1500];
            assert_eq!(kernel.recv(&mut out).unwrap(), frame.len());
            assert_eq!(&out[..frame.len()], frame.as_slice());
        }
    }

    #[test]
    fn packets_that_are_not_ip_are_refused() {
        for framing in [Framing::RawIp, Framing::AfPrefixed] {
            let (device, kernel) = pair(framing);
            for packet in [&[0x15, 0, 0][..], &[]] {
                let error = device.try_send(packet).unwrap_err();
                assert_eq!(error.kind(), ErrorKind::InvalidInput);
            }
            kernel.set_nonblocking(true).unwrap();
            let mut out = [0u8; 16];
            assert_eq!(
                kernel.recv(&mut out).unwrap_err().kind(),
                ErrorKind::WouldBlock
            );
        }
    }

    #[test]
    fn a_full_descriptor_reports_would_block() {
        for framing in [Framing::RawIp, Framing::AfPrefixed] {
            let (device, kernel) = pair(framing);
            let mut sent = 0usize;
            while device.try_send(&V4).unwrap() {
                sent += 1;
                assert!(sent < 1_000_000, "the socket pair never filled up");
            }
            assert!(sent > 0);
            let mut out = [0u8; 64];
            kernel.recv(&mut out).unwrap();
            assert!(device.try_send(&V4).unwrap());
        }
    }

    #[test]
    fn blocking_mode_can_be_switched() {
        let (device, _kernel) = pair(Framing::RawIp);
        let is_nonblocking = |device: &TunDevice| {
            // SAFETY: the device's descriptor is open; F_GETFL takes no
            // argument.
            let flags = unsafe { libc::fcntl(device.as_raw_fd(), libc::F_GETFL) };
            flags & libc::O_NONBLOCK != 0
        };
        assert!(is_nonblocking(&device));
        device.set_nonblocking(false).unwrap();
        assert!(!is_nonblocking(&device));
        device.set_nonblocking(true).unwrap();
        assert!(is_nonblocking(&device));
    }
}
