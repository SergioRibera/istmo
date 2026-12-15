//! A [`TunDevice`] waited on with tokio's reactor (`tokio` feature).

use std::io;

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

use super::{Framing, TunDevice};

/// A [`TunDevice`] registered with the current tokio runtime's I/O driver,
/// so a task waiting for packets is woken by the runtime itself.
///
/// [`recv`](Self::recv) and [`send`](Self::send) take `&self`: one
/// `Arc<TokioTunDevice>` serves a reader task and a writer task at once.
/// Packets are bare IP whatever the device's [`Framing`].
///
/// ```no_run
/// # async fn run(device: istmo_vpn::TunDevice) -> std::io::Result<()> {
/// use std::sync::Arc;
///
/// use istmo_vpn::TokioTunDevice;
///
/// // Inside a tokio runtime with I/O enabled.
/// let device = Arc::new(TokioTunDevice::new(device)?);
/// let reader = Arc::clone(&device);
/// tokio::spawn(async move {
///     let mut packet = vec![0u8; 1500];
///     while let Ok(len) = reader.recv(&mut packet).await {
///         // encrypt `packet[..len]` and send it to the peer
///         # let _ = len;
///     }
/// });
/// # let packet = [0x45u8; 20];
/// device.send(&packet).await?; // a packet the peer sent
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct TokioTunDevice {
    io: AsyncFd<TunDevice>,
}

impl TokioTunDevice {
    /// Makes `device` non-blocking and registers it with the current tokio
    /// runtime (must be called inside one).
    ///
    /// # Errors
    ///
    /// Called outside a tokio runtime, the descriptor could not be made
    /// non-blocking, or the runtime refused it. The device is dropped then
    /// (an owned descriptor is closed).
    ///
    /// # Panics
    ///
    /// When the runtime was built without its I/O driver
    /// (`Builder::enable_io`), as tokio does.
    pub fn new(device: TunDevice) -> io::Result<Self> {
        if tokio::runtime::Handle::try_current().is_err() {
            return Err(io::Error::other(
                "TokioTunDevice::new outside a tokio runtime",
            ));
        }
        device.set_nonblocking(true)?;
        // SAFETY: the `TunDevice` is moved into the `AsyncFd` and its
        // descriptor stays open and the same for the whole registration:
        // an owned descriptor closes only when the device drops, after
        // `AsyncFd` deregisters it, and the iOS provider's borrowed `utun`
        // stays open while the tunnel runs, which the handler outlives
        // only after dropping the device in `TunnelHandler::stop`.
        // `as_raw_fd` always returns that descriptor.
        let io = unsafe { AsyncFd::register(device) }?;
        Ok(Self { io })
    }

    /// How packets on the device are framed (handled by this type: callers
    /// always see bare IP).
    #[must_use]
    pub fn framing(&self) -> Framing {
        self.io.get_ref().framing()
    }

    /// Waits for one packet and reads it into `buf` as bare IP, returning
    /// its length; see [`TunDevice::try_recv`].
    ///
    /// Cancel safe: dropping the future before it completes loses no
    /// packet.
    ///
    /// # Errors
    ///
    /// The descriptor failed or the tunnel was torn down.
    pub async fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        match self.io.get_ref().recv_now(buf) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                self.io
                    .async_io(Interest::READABLE, |device| device.recv_now(buf))
                    .await
            }
            done => done,
        }
    }

    /// One packet if one is queued, without waiting; see
    /// [`TunDevice::try_recv`].
    ///
    /// # Errors
    ///
    /// The descriptor failed or the tunnel was torn down.
    pub fn try_recv(&self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        self.io.get_ref().try_recv(buf)
    }

    /// Writes one bare IP packet, waiting for room when the descriptor
    /// would block; see [`TunDevice::try_send`].
    ///
    /// Cancel safe: a packet is written whole or not at all.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] when `packet` is neither IPv4 nor
    /// IPv6; otherwise the OS refused the packet or the descriptor failed.
    pub async fn send(&self, packet: &[u8]) -> io::Result<()> {
        match self.io.get_ref().send_now(packet) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                self.io
                    .async_io(Interest::WRITABLE, |device| device.send_now(packet))
                    .await
            }
            done => done,
        }
    }

    /// Deregisters the device from the runtime and hands it back, still
    /// non-blocking.
    #[must_use]
    pub fn into_inner(self) -> TunDevice {
        self.io.into_inner()
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixDatagram;
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;

    const V4: [u8; 20] = [
        0x45, 0, 0, 20, 0, 0, 0x40, 0, 64, 17, 0, 0, 10, 0, 0, 1, 10, 0, 0, 2,
    ];

    const fn assert_send_sync<T: Send + Sync>() {}
    const _: () = assert_send_sync::<TokioTunDevice>();

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_io()
            .enable_time()
            .build()
            .unwrap()
    }

    #[test]
    fn new_outside_a_runtime_fails() {
        let (ours, _kernel) = UnixDatagram::pair().unwrap();
        let device = TunDevice::from_owned(OwnedFd::from(ours), Framing::RawIp);
        assert!(TokioTunDevice::new(device).is_err());
    }

    #[test]
    fn one_device_serves_a_reader_and_a_writer_task() {
        let (ours, kernel) = UnixDatagram::pair().unwrap();
        // Blocking: `new` must switch it.
        let device = TunDevice::from_owned(OwnedFd::from(ours), Framing::AfPrefixed);
        let mut v6 = [0u8; 40];
        v6[0] = 0x60;

        runtime().block_on(async move {
            let device = Arc::new(TokioTunDevice::new(device).unwrap());
            assert_eq!(device.framing(), Framing::AfPrefixed);
            let mut buf = [0u8; 1500];
            assert_eq!(device.try_recv(&mut buf).unwrap(), None);

            // The reader waits before the kernel side sends anything.
            let reader = Arc::clone(&device);
            let read = tokio::spawn(async move {
                let mut buf = [0u8; 1500];
                let len = reader.recv(&mut buf).await.unwrap();
                buf[..len].to_vec()
            });
            tokio::time::sleep(Duration::from_millis(50)).await;
            let mut frame = libc::AF_INET6.cast_unsigned().to_be_bytes().to_vec();
            frame.extend_from_slice(&v6);
            kernel.send(&frame).unwrap();
            assert_eq!(read.await.unwrap(), v6);

            // The writer fills the socket, then waits until the kernel
            // side drains one packet.
            while device.try_recv(&mut buf).unwrap().is_some() {}
            let mut queued = 0usize;
            while device.io.get_ref().try_send(&V4).unwrap() {
                queued += 1;
            }
            let writer = Arc::clone(&device);
            let write = tokio::spawn(async move { writer.send(&V4).await });
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(!write.is_finished());
            let drain = tokio::task::spawn_blocking(move || {
                let mut out = [0u8; 64];
                let mut frames = Vec::new();
                for _ in 0..=queued {
                    let len = kernel.recv(&mut out).unwrap();
                    frames.push(out[..len].to_vec());
                }
                frames
            });
            write.await.unwrap().unwrap();
            let frames = drain.await.unwrap();
            let mut expected = libc::AF_INET.cast_unsigned().to_be_bytes().to_vec();
            expected.extend_from_slice(&V4);
            assert!(frames.iter().all(|frame| *frame == expected));

            let device = Arc::into_inner(device).unwrap().into_inner();
            assert_eq!(device.framing(), Framing::AfPrefixed);
        });
    }
}
