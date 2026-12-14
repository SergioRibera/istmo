//! The socket pair bridging an iOS provider's `packetFlow` to Rust.
//!
//! The native side reads packets with `packetFlow.readPackets` and sends
//! each as one datagram into its end; datagrams Rust writes come out of
//! that end and go to `packetFlow.writePackets`. Datagram sockets keep
//! packet boundaries, so the Rust end reads and writes exactly like an
//! Android tunnel descriptor.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixDatagram;
use std::time::Duration;

/// How long the native reader blocks before it looks whether its pump was
/// stopped.
const NATIVE_READ_TIMEOUT: Duration = Duration::from_secs(1);

/// `(rust, native)`: Rust's end is non-blocking, like an Android tunnel
/// descriptor; the native end blocks for at most [`NATIVE_READ_TIMEOUT`]
/// per read. Both are close-on-exec.
pub(super) fn socket_pair() -> io::Result<(OwnedFd, OwnedFd)> {
    let (rust, native) = UnixDatagram::pair()?;
    rust.set_nonblocking(true)?;
    native.set_read_timeout(Some(NATIVE_READ_TIMEOUT))?;
    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "tvos"))]
    for socket in [&rust, &native] {
        darwin::tune(socket)?;
    }
    Ok((OwnedFd::from(rust), OwnedFd::from(native)))
}

#[cfg(any(target_os = "ios", target_os = "macos", target_os = "tvos"))]
mod darwin {
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixDatagram;

    /// Darwin caps a local datagram at its socket's send buffer, 2 KiB by
    /// default (`net.local.dgram.maxdgram`): too small for a 9000-byte
    /// MTU, and a burst would overflow the receive side.
    const BUFFER_BYTES: libc::c_int = 512 * 1024;

    /// Larger buffers, and no `SIGPIPE` when the other end is gone (Darwin
    /// has no `MSG_NOSIGNAL`; the native pump sends with plain `send`).
    pub(super) fn tune(socket: &UnixDatagram) -> io::Result<()> {
        for (option, value) in [
            (libc::SO_SNDBUF, BUFFER_BYTES),
            (libc::SO_RCVBUF, BUFFER_BYTES),
            (libc::SO_NOSIGPIPE, 1),
        ] {
            // SAFETY: `socket` is an open socket for the whole call;
            // `setsockopt` reads `size_of::<c_int>()` bytes from `value`,
            // a live `c_int`.
            let result = unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::SOL_SOCKET,
                    option,
                    (&raw const value).cast(),
                    libc::socklen_t::try_from(size_of::<libc::c_int>())
                        .expect("invariant: c_int size fits socklen_t"),
                )
            };
            if result != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;

    use super::*;

    #[test]
    fn datagrams_keep_their_boundaries_and_rust_never_blocks() {
        let (rust, native) = socket_pair().unwrap();
        let rust = UnixDatagram::from(rust);
        let native = UnixDatagram::from(native);
        let mut buf = [0; 64];
        assert_eq!(
            rust.recv(&mut buf).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(native.read_timeout().unwrap(), Some(NATIVE_READ_TIMEOUT));
        native.send(&[0x45, 1, 2]).unwrap();
        native.send(&[0x60, 3]).unwrap();
        assert_eq!(rust.recv(&mut buf).unwrap(), 3);
        assert_eq!(rust.recv(&mut buf).unwrap(), 2);
        rust.send(&[0x45; 40]).unwrap();
        assert_eq!(native.recv(&mut buf).unwrap(), 40);
    }
}
