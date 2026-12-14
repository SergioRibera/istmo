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

/// `(rust, native)`: Rust's end is non-blocking, like an Android tunnel
/// descriptor; the native end is blocking for its reader thread. Both are
/// close-on-exec.
pub(super) fn socket_pair() -> io::Result<(OwnedFd, OwnedFd)> {
    let (rust, native) = UnixDatagram::pair()?;
    rust.set_nonblocking(true)?;
    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "tvos"))]
    {
        darwin::grow_buffers(&rust)?;
        darwin::grow_buffers(&native)?;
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

    pub(super) fn grow_buffers(socket: &UnixDatagram) -> io::Result<()> {
        let bytes = BUFFER_BYTES;
        for option in [libc::SO_SNDBUF, libc::SO_RCVBUF] {
            // SAFETY: `socket` is an open socket for the whole call;
            // `setsockopt` reads `size_of::<c_int>()` bytes from `bytes`,
            // a live `c_int`.
            let result = unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::SOL_SOCKET,
                    option,
                    (&raw const bytes).cast(),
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
        native.send(&[0x45, 1, 2]).unwrap();
        native.send(&[0x60, 3]).unwrap();
        assert_eq!(rust.recv(&mut buf).unwrap(), 3);
        assert_eq!(rust.recv(&mut buf).unwrap(), 2);
        rust.send(&[0x45; 40]).unwrap();
        assert_eq!(native.recv(&mut buf).unwrap(), 40);
    }
}
