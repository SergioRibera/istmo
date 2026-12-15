//! Tunnel queues waited on with tokio's reactor (`tokio` feature).
//!
//! On Linux and macOS the queue's descriptor is registered with the
//! runtime's I/O driver (`AsyncFd`), so a task parked on a queue is woken
//! by the worker thread that polls the driver, with no hop through
//! `async-io`'s reactor thread. On Windows there is no descriptor to
//! register: reads wait on the Wintun read event through the queue's own
//! waiter thread, exactly as [`TunReader::recv`](super::TunReader::recv)
//! does, so these types only exist there to keep code portable.

use std::fmt;
use std::io::{self, IoSlice};
use std::sync::Arc;

#[cfg(unix)]
use std::os::fd::{AsRawFd, RawFd};

#[cfg(unix)]
use tokio::io::unix::AsyncFd;

use super::{FrameFormat, Offloads, TunQueue, fill_batch, imp, would_block_to_none};

/// The queue as registered with the runtime.
#[cfg(unix)]
type Io = Arc<AsyncFd<Registered>>;
#[cfg(target_os = "windows")]
type Io = Arc<imp::Queue>;

/// Owns the platform queue, hence its descriptor, for as long as the
/// runtime holds the registration.
#[cfg(unix)]
struct Registered(Arc<imp::Queue>);

#[cfg(unix)]
impl AsRawFd for Registered {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_fd().as_raw_fd()
    }
}

/// A [`TunQueue`] whose waits happen on the current tokio runtime.
///
/// ```no_run
/// # async fn run(queue: istmo_vpn::desktop::TunQueue) -> std::io::Result<()> {
/// use istmo_vpn::desktop::TokioTunQueue;
///
/// // Inside a tokio runtime with I/O enabled.
/// let (mut reader, writer) = TokioTunQueue::new(queue)?.split();
/// let mut frame = vec![0u8; 65_535 + 10];
/// let len = reader.recv(&mut frame).await?;
/// writer.send(&frame[..len]).await?;
/// # Ok(())
/// # }
/// ```
pub struct TokioTunQueue {
    reader: TokioTunReader,
    writer: TokioTunWriter,
}

/// The reading half of a [`TokioTunQueue`]: the only reader of that queue.
pub struct TokioTunReader {
    io: Io,
    format: FrameFormat,
    offloads: Offloads,
}

/// The writing half of a [`TokioTunQueue`]; clones write to the same queue.
#[derive(Clone)]
pub struct TokioTunWriter {
    io: Io,
    format: FrameFormat,
    offloads: Offloads,
}

impl fmt::Debug for TokioTunQueue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokioTunQueue")
            .field("format", &self.reader.format)
            .field("offloads", &self.reader.offloads)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for TokioTunReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokioTunReader")
            .field("format", &self.format)
            .field("offloads", &self.offloads)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for TokioTunWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokioTunWriter")
            .field("format", &self.format)
            .field("offloads", &self.offloads)
            .finish_non_exhaustive()
    }
}

impl TokioTunQueue {
    /// Registers `queue` with the current tokio runtime's I/O driver
    /// (Linux, macOS). Both halves of `queue` are taken, so its descriptor
    /// is registered exactly once.
    ///
    /// # Errors
    ///
    /// Called outside a tokio runtime, or the runtime refused the
    /// descriptor.
    ///
    /// # Panics
    ///
    /// When the runtime was built without its I/O driver
    /// (`Builder::enable_io`), as tokio does.
    pub fn new(queue: TunQueue) -> io::Result<Self> {
        let format = queue.frame_format();
        let offloads = queue.offloads();
        let io = register(queue.into_inner())?;
        Ok(Self {
            reader: TokioTunReader {
                io: Arc::clone(&io),
                format,
                offloads,
            },
            writer: TokioTunWriter {
                io,
                format,
                offloads,
            },
        })
    }

    /// The reader and the writer, to move into separate tasks.
    #[must_use]
    pub fn split(self) -> (TokioTunReader, TokioTunWriter) {
        (self.reader, self.writer)
    }

    /// Frame layout.
    #[must_use]
    pub const fn frame_format(&self) -> FrameFormat {
        self.reader.format
    }

    /// Offloads in effect.
    #[must_use]
    pub const fn offloads(&self) -> Offloads {
        self.reader.offloads
    }
}

#[cfg(unix)]
fn register(queue: Arc<imp::Queue>) -> io::Result<Io> {
    if tokio::runtime::Handle::try_current().is_err() {
        return Err(io::Error::other(
            "TokioTunQueue::new outside a tokio runtime",
        ));
    }
    // SAFETY: `Registered` owns the platform queue, which owns the
    // descriptor and closes it only when dropped, so the descriptor stays
    // open and refers to the same file description for the whole life of
    // the `AsyncFd`; `as_raw_fd` always returns that descriptor.
    let registered = unsafe { AsyncFd::register(Registered(queue)) }?;
    Ok(Arc::new(registered))
}

#[cfg(target_os = "windows")]
#[expect(
    clippy::unnecessary_wraps,
    reason = "same signature as the registering backends"
)]
const fn register(queue: Arc<imp::Queue>) -> io::Result<Io> {
    Ok(queue)
}

#[cfg(unix)]
fn queue(io: &Io) -> &imp::Queue {
    &io.get_ref().0
}

#[cfg(target_os = "windows")]
fn queue(io: &Io) -> &imp::Queue {
    io
}

/// Waits for readability and reads one frame.
#[cfg(unix)]
async fn wait_and_read(io: &Io, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        let mut ready = io.readable().await?;
        // `try_io` clears the readiness when the read would block.
        if let Ok(done) = ready.try_io(|io| io.get_ref().0.read_now(buf)) {
            return done;
        }
    }
}

/// Waits for the read event through the queue's waiter thread.
#[cfg(target_os = "windows")]
async fn wait_and_read(io: &Io, buf: &mut [u8]) -> io::Result<usize> {
    io.recv(buf).await
}

/// Waits for writability and writes one frame.
#[cfg(unix)]
async fn wait_and_write(io: &Io, frame: &[IoSlice<'_>]) -> io::Result<()> {
    loop {
        let mut ready = io.writable().await?;
        if let Ok(done) = ready.try_io(|io| io.get_ref().0.write_now(frame)) {
            return done;
        }
    }
}

/// Wintun writes never wait.
#[cfg(target_os = "windows")]
#[expect(clippy::unused_async, reason = "same signature as the unix backends")]
async fn wait_and_write(io: &Io, frame: &[IoSlice<'_>]) -> io::Result<()> {
    io.write_now(frame)
}

impl TokioTunReader {
    /// Frame layout.
    #[must_use]
    pub const fn frame_format(&self) -> FrameFormat {
        self.format
    }

    /// Offloads in effect.
    #[must_use]
    pub const fn offloads(&self) -> Offloads {
        self.offloads
    }

    /// Waits for one frame and reads it into `buf`, returning its length;
    /// see [`TunReader::recv`](super::TunReader::recv).
    ///
    /// # Errors
    ///
    /// The device failed or was removed.
    pub async fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match queue(&self.io).read_now(buf) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                wait_and_read(&self.io, buf).await
            }
            done => done,
        }
    }

    /// Reads one frame if one is queued, without waiting.
    ///
    /// # Errors
    ///
    /// The device failed or was removed.
    pub fn try_recv(&mut self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        would_block_to_none(queue(&self.io).read_now(buf))
    }

    /// Waits for at least one frame, then reads as many as are queued; see
    /// [`TunReader::recv_batch`](super::TunReader::recv_batch).
    ///
    /// # Errors
    ///
    /// The device failed or was removed.
    pub async fn recv_batch<B: AsMut<[u8]>>(
        &mut self,
        bufs: &mut [B],
        lens: &mut [usize],
    ) -> io::Result<usize> {
        let (Some(first), Some(first_len)) = (bufs.first_mut(), lens.first_mut()) else {
            return Ok(0);
        };
        *first_len = self.recv(first.as_mut()).await?;
        fill_batch(bufs, lens, |buf| self.try_recv(buf))
    }
}

impl TokioTunWriter {
    /// Frame layout.
    #[must_use]
    pub const fn frame_format(&self) -> FrameFormat {
        self.format
    }

    /// Offloads in effect.
    #[must_use]
    pub const fn offloads(&self) -> Offloads {
        self.offloads
    }

    /// Writes one frame.
    ///
    /// # Errors
    ///
    /// The OS refused the frame or the device failed.
    pub async fn send(&self, frame: &[u8]) -> io::Result<()> {
        self.send_vectored(&[IoSlice::new(frame)]).await
    }

    /// Writes one frame given as slices; see
    /// [`TunWriter::send_vectored`](super::TunWriter::send_vectored).
    ///
    /// # Errors
    ///
    /// The OS refused the frame or the device failed.
    pub async fn send_vectored(&self, frame: &[IoSlice<'_>]) -> io::Result<()> {
        match queue(&self.io).write_now(frame) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                wait_and_write(&self.io, frame).await
            }
            done => done,
        }
    }

    /// Writes every frame of `frames` in order.
    ///
    /// # Errors
    ///
    /// The first frame the OS refused; the frames before it were written.
    pub async fn send_batch<F: AsRef<[u8]> + Sync>(&self, frames: &[F]) -> io::Result<()> {
        for frame in frames {
            self.send(frame.as_ref()).await?;
        }
        Ok(())
    }

    /// Writes one frame if the queue takes it now; see
    /// [`TunWriter::try_send`](super::TunWriter::try_send).
    ///
    /// # Errors
    ///
    /// The OS refused the frame or the device failed.
    pub fn try_send(&self, frame: &[u8]) -> io::Result<bool> {
        self.try_send_vectored(&[IoSlice::new(frame)])
    }

    /// [`TokioTunWriter::try_send`] with the frame given as slices.
    ///
    /// # Errors
    ///
    /// The OS refused the frame or the device failed.
    pub fn try_send_vectored(&self, frame: &[IoSlice<'_>]) -> io::Result<bool> {
        would_block_to_none(queue(&self.io).write_now(frame)).map(|sent| sent.is_some())
    }
}
