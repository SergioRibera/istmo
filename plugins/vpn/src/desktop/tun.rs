//! The tunnel device: a TUN interface the OS routes packets into, read and
//! written as frames by one task per queue.
//!
//! Waiting for a queue happens on `async-io`'s reactor by default, which
//! runs on its own thread: every wakeup crosses threads. Callers on another
//! runtime wait on theirs instead, through the descriptor ([`AsFd`] on
//! Linux and macOS, the read event on Windows) and the non-blocking
//! [`TunReader::try_recv`] / [`TunWriter::try_send`], or with the `tokio`
//! feature's `TokioTunQueue`.
//!
//! [`AsFd`]: std::os::fd::AsFd

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(feature = "tokio")]
mod on_tokio;
#[cfg(unix)]
pub(crate) mod unix;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub(crate) mod wintun;

use std::fmt;
use std::io::{self, IoSlice};
use std::num::NonZeroUsize;
#[cfg(target_os = "windows")]
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, Weak};

#[cfg(target_os = "linux")]
use linux as imp;
#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(target_os = "windows")]
use windows as imp;

use super::Interface;
use super::packet::CoalesceConfig;

#[cfg(feature = "tokio")]
pub use on_tokio::{TokioTunQueue, TokioTunReader, TokioTunWriter};

/// Default MTU: a 1500-byte underlay minus outer IPv6, UDP and encryption
/// overhead, and the IPv6 minimum.
pub const DEFAULT_MTU: u32 = 1280;

/// How to create the tunnel device.
///
/// ```
/// use std::num::NonZeroUsize;
///
/// use istmo_vpn::desktop::TunConfig;
///
/// let queues = NonZeroUsize::new(4).expect("4 is not zero");
/// let config = TunConfig::default().name("acme%d").mtu(1280).queues(queues);
/// # let _ = config;
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunConfig {
    name: Option<String>,
    mtu: u32,
    queues: NonZeroUsize,
    offload: bool,
    qdisc: QueueDiscipline,
    #[cfg(target_os = "windows")]
    wintun: WintunOptions,
}

/// The queueing discipline of a Linux TUN istmo creates
/// ([`TunConfig::queue_discipline`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum QueueDiscipline {
    /// `noqueue` as the root qdisc (the default), as kernel `WireGuard`
    /// interfaces have: packets go straight to the queue's ring, and GSO
    /// super-packets reach it whole. Qdiscs that split GSO packets (`cake`
    /// by default, the system default on some hosts) would otherwise hand
    /// the queue only MSS-sized packets whatever offloads were accepted.
    #[default]
    NoQueue,
    /// Keep whatever qdisc the system attaches (`net.core.default_qdisc`),
    /// for callers that shape or prioritise the tunnel's traffic
    /// themselves.
    System,
}

/// Wintun-specific settings (Windows).
#[cfg(target_os = "windows")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WintunOptions {
    pub(crate) dll: Option<PathBuf>,
    pub(crate) tunnel_type: String,
    pub(crate) guid: Option<u128>,
    pub(crate) ring_capacity: u32,
}

impl Default for TunConfig {
    fn default() -> Self {
        Self {
            name: None,
            mtu: DEFAULT_MTU,
            queues: NonZeroUsize::MIN,
            offload: true,
            qdisc: QueueDiscipline::NoQueue,
            #[cfg(target_os = "windows")]
            wintun: WintunOptions {
                dll: None,
                tunnel_type: "istmo".to_owned(),
                guid: None,
                ring_capacity: wintun::DEFAULT_RING_CAPACITY,
            },
        }
    }
}

impl TunConfig {
    /// Interface name hint.
    ///
    /// * Linux: the name, at most 15 bytes; `%d` lets the kernel number it
    ///   (`acme%d` → `acme0`). Default `istmo%d`.
    /// * macOS: only `utunN` is honoured (asks for unit `N`); any other
    ///   name, or none, takes the next free `utun`.
    /// * Windows: the Wintun adapter's name (alias), `%d` removed. Default
    ///   `istmo`.
    #[must_use]
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Interface MTU (default [`DEFAULT_MTU`]), set when the device is
    /// created.
    #[must_use]
    pub const fn mtu(mut self, mtu: u32) -> Self {
        self.mtu = mtu;
        self
    }

    /// Queues to open (default 1). Linux opens one descriptor per queue
    /// (`IFF_MULTI_QUEUE`) so each can be served by its own thread; macOS
    /// and Windows have one queue per interface and open one.
    #[must_use]
    pub const fn queues(mut self, queues: NonZeroUsize) -> Self {
        self.queues = queues;
        self
    }

    /// Ask for segmentation and checksum offloads (default on). Linux
    /// only: the queues then read and write [`FrameFormat::VirtioNet`]
    /// frames. Ignored elsewhere.
    #[must_use]
    pub const fn offload(mut self, offload: bool) -> Self {
        self.offload = offload;
        self
    }

    /// The root qdisc of the interface (default
    /// [`QueueDiscipline::NoQueue`]). Linux only: macOS and Windows have no
    /// configurable qdisc layer in front of `utun` / Wintun, which take no
    /// segmentation offloads either. Ignored elsewhere.
    #[must_use]
    pub const fn queue_discipline(mut self, qdisc: QueueDiscipline) -> Self {
        self.qdisc = qdisc;
        self
    }

    /// Load `wintun.dll` from this path instead of the executable's
    /// directory (then `System32`).
    #[cfg(target_os = "windows")]
    #[must_use]
    pub fn wintun_dll(mut self, path: impl Into<PathBuf>) -> Self {
        self.wintun.dll = Some(path.into());
        self
    }

    /// Wintun tunnel type, shown by Windows as the adapter's description
    /// (default `istmo`).
    #[cfg(target_os = "windows")]
    #[must_use]
    pub fn wintun_tunnel_type(mut self, tunnel_type: impl Into<String>) -> Self {
        self.wintun.tunnel_type = tunnel_type.into();
        self
    }

    /// The adapter GUID; a stable one keeps Windows from creating a new
    /// network profile on every start. Random when unset.
    #[cfg(target_os = "windows")]
    #[must_use]
    pub const fn wintun_guid(mut self, guid: u128) -> Self {
        self.wintun.guid = Some(guid);
        self
    }

    /// Size of each Wintun ring in bytes, a power of two between 128 KiB
    /// and 64 MiB (default 4 MiB).
    #[cfg(target_os = "windows")]
    #[must_use]
    pub const fn wintun_ring_capacity(mut self, bytes: u32) -> Self {
        self.wintun.ring_capacity = bytes;
        self
    }

    pub(crate) fn name_hint(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub(crate) const fn mtu_value(&self) -> u32 {
        self.mtu
    }

    pub(crate) const fn queue_count(&self) -> NonZeroUsize {
        self.queues
    }

    #[cfg(target_os = "linux")]
    pub(crate) const fn wants_offload(&self) -> bool {
        self.offload
    }

    #[cfg(target_os = "linux")]
    pub(crate) const fn qdisc(&self) -> QueueDiscipline {
        self.qdisc
    }

    #[cfg(target_os = "windows")]
    pub(crate) const fn wintun_options(&self) -> &WintunOptions {
        &self.wintun
    }
}

/// How frames on a [`TunQueue`] are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameFormat {
    /// One bare IP packet per frame.
    Ip,
    /// A 10-byte `struct virtio_net_hdr`
    /// ([`VirtioNetHdr`](super::packet::VirtioNetHdr)) followed by an IP
    /// packet, which may be a GSO super-packet of up to 64 KiB on reads
    /// (split it with [`gso::segment`](super::packet::gso::segment)) and
    /// on writes (build it with [`Coalescer`](super::packet::Coalescer)).
    /// Linux with offloads only.
    VirtioNet,
}

/// Offloads the kernel accepted (Linux; all off elsewhere).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Offloads {
    /// `TUN_F_CSUM`: reads may carry partial checksums.
    pub csum: bool,
    /// `TUN_F_TSO4 | TUN_F_TSO6`: TCP super-packets both ways.
    pub tso: bool,
    /// `TUN_F_USO4 | TUN_F_USO6` (Linux 6.2+): UDP super-packets both ways.
    pub uso: bool,
}

impl Offloads {
    /// What a [`Coalescer`](super::packet::Coalescer) may build for this
    /// device.
    #[must_use]
    pub const fn coalesce(self) -> CoalesceConfig {
        CoalesceConfig {
            tcp: self.tso,
            udp: self.uso,
        }
    }
}

/// A tunnel interface and its queues. Dropping the last queue removes the
/// interface (Linux, macOS) or closes the Wintun adapter (Windows), with
/// every address and route on it.
#[derive(Debug)]
pub struct Tun {
    interface: Interface,
    mtu: u32,
    offloads: Offloads,
    format: FrameFormat,
    qdisc_replaced: bool,
    queues: Vec<TunQueue>,
}

impl Tun {
    /// Creates the interface with its queues.
    ///
    /// # Errors
    ///
    /// [`TunError`] when the configuration is invalid, the process lacks
    /// the privileges (Linux `CAP_NET_ADMIN`, macOS root, Windows
    /// administrator), Wintun cannot be loaded, or the OS refuses the
    /// device.
    pub fn create(config: &TunConfig) -> Result<Self, TunError> {
        if config.mtu_value() < 576 || config.mtu_value() > 65_535 {
            return Err(TunError::InvalidMtu(config.mtu_value()));
        }
        let created = imp::create(config)?;
        tracing::info!(
            interface = %created.interface,
            queues = created.queues.len(),
            mtu = config.mtu_value(),
            offloads = ?created.offloads,
            "tunnel device created"
        );
        let format = created.format;
        let offloads = created.offloads;
        let queues: Vec<TunQueue> = created
            .queues
            .into_iter()
            .map(|inner| TunQueue::new(inner, format, offloads))
            .collect();
        OwnTunnels::track(created.interface.index(), &queues);
        Ok(Self {
            interface: created.interface,
            mtu: config.mtu_value(),
            offloads,
            format,
            qdisc_replaced: created.qdisc_replaced,
            queues,
        })
    }

    /// The interface.
    #[must_use]
    pub const fn interface(&self) -> &Interface {
        &self.interface
    }

    /// The MTU set at creation.
    #[must_use]
    pub const fn mtu(&self) -> u32 {
        self.mtu
    }

    /// Offloads in effect.
    #[must_use]
    pub const fn offloads(&self) -> Offloads {
        self.offloads
    }

    /// Frame layout of every queue.
    #[must_use]
    pub const fn frame_format(&self) -> FrameFormat {
        self.format
    }

    /// Whether istmo made `noqueue` the interface's root qdisc
    /// ([`QueueDiscipline::NoQueue`]). `false` when the configuration asked
    /// for [`QueueDiscipline::System`], on macOS and Windows (no qdisc),
    /// and when Linux refused the change: creation does not fail for it,
    /// the reason is logged at debug level, and the system's qdisc stays
    /// (which may split GSO packets).
    #[must_use]
    pub const fn qdisc_replaced(&self) -> bool {
        self.qdisc_replaced
    }

    /// Number of queues.
    #[must_use]
    pub const fn queue_count(&self) -> usize {
        self.queues.len()
    }

    /// The interface and its queues, to hand each queue to its own task.
    #[must_use]
    pub fn into_parts(self) -> (Interface, Vec<TunQueue>) {
        (self.interface, self.queues)
    }
}

/// The interfaces this process's [`Tun`]s created, by index, each with
/// its queues held weakly: the interface lives exactly as long as one of
/// its queues does (closing the last one removes the interface or the
/// Wintun adapter), so an entry whose queues are all gone is stale even
/// when the OS has given its index to another interface since.
pub(crate) struct OwnTunnels;

static OWN_TUNNELS: Mutex<Vec<(u32, Weak<imp::Queue>)>> = Mutex::new(Vec::new());

impl OwnTunnels {
    fn track(index: u32, queues: &[TunQueue]) {
        let mut own = OWN_TUNNELS.lock().unwrap_or_else(PoisonError::into_inner);
        own.retain(|(_, queue)| queue.strong_count() > 0);
        own.extend(
            queues
                .iter()
                .map(|queue| (index, Arc::downgrade(&queue.reader.inner))),
        );
    }

    /// Whether interface `index` is a tunnel a live [`Tun`] of this
    /// process created.
    pub(crate) fn contains(index: u32) -> bool {
        OWN_TUNNELS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|(own, queue)| *own == index && queue.strong_count() > 0)
    }
}

/// What a platform backend created.
pub(crate) struct Created {
    pub(crate) interface: Interface,
    pub(crate) offloads: Offloads,
    pub(crate) format: FrameFormat,
    /// `noqueue` was installed as the root qdisc (Linux).
    pub(crate) qdisc_replaced: bool,
    pub(crate) queues: Vec<imp::Queue>,
}

/// One queue of a [`Tun`]: its reader and its writer.
///
/// Reads take `&mut self`, so one queue has exactly one reader; writes take
/// `&self`. [`TunQueue::split`] separates the two for a reading task and
/// any number of writing tasks ([`TunWriter`] is `Clone`, [`TunReader`]
/// is not). Reads return whole frames; writes are one frame each and never
/// partial.
///
/// # Waiting on another reactor
///
/// The async methods wait on `async-io`'s reactor, registering the queue
/// with it the first time they have to wait. To wait on the runtime the
/// application already runs instead (one fewer thread hop per wakeup):
///
/// * tokio: the `tokio` feature's `TokioTunQueue`.
/// * Any other reactor on Linux and macOS: register the descriptor
///   ([`AsFd`](std::os::fd::AsFd), the same for the queue, its reader and
///   its writer) for readability and writability, then loop on
///   [`TunReader::try_recv`] / [`TunWriter::try_send`] until they report
///   that the queue would block before waiting again. The descriptor is
///   non-blocking, stays open and refers to the same file description for
///   as long as any half of the queue lives, which is what reactors that
///   take a raw descriptor ask their caller to guarantee. Register it once
///   per reactor (the reader and the writer share it).
/// * Windows: wait on `TunReader::read_event` (Wintun sets it when the
///   receive ring has packets), then read with [`TunReader::try_recv`]
///   until it returns `None`. Writes never wait.
#[derive(Debug)]
pub struct TunQueue {
    reader: TunReader,
    writer: TunWriter,
}

/// The reading half of a [`TunQueue`]: the only reader of that queue.
pub struct TunReader {
    inner: Arc<imp::Queue>,
    format: FrameFormat,
    offloads: Offloads,
}

/// The writing half of a [`TunQueue`]; clones write to the same queue.
#[derive(Clone)]
pub struct TunWriter {
    inner: Arc<imp::Queue>,
    format: FrameFormat,
    offloads: Offloads,
}

impl fmt::Debug for TunReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TunReader")
            .field("format", &self.format)
            .field("offloads", &self.offloads)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for TunWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TunWriter")
            .field("format", &self.format)
            .field("offloads", &self.offloads)
            .finish_non_exhaustive()
    }
}

impl TunQueue {
    fn new(inner: imp::Queue, format: FrameFormat, offloads: Offloads) -> Self {
        let inner = Arc::new(inner);
        Self {
            reader: TunReader {
                inner: Arc::clone(&inner),
                format,
                offloads,
            },
            writer: TunWriter {
                inner,
                format,
                offloads,
            },
        }
    }

    /// The reader and the writer, to move into separate tasks.
    #[must_use]
    pub fn split(self) -> (TunReader, TunWriter) {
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

    /// See [`TunReader::recv`].
    ///
    /// # Errors
    ///
    /// The device failed or was removed.
    pub async fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.reader.recv(buf).await
    }

    /// See [`TunReader::try_recv`].
    ///
    /// # Errors
    ///
    /// The device failed or was removed.
    pub fn try_recv(&mut self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        self.reader.try_recv(buf)
    }

    /// See [`TunReader::read_event`].
    #[cfg(target_os = "windows")]
    #[must_use]
    pub fn read_event(&self) -> std::os::windows::io::BorrowedHandle<'_> {
        self.reader.read_event()
    }

    /// See [`TunReader::recv_batch`].
    ///
    /// # Errors
    ///
    /// The device failed or was removed.
    pub async fn recv_batch<B: AsMut<[u8]>>(
        &mut self,
        bufs: &mut [B],
        lens: &mut [usize],
    ) -> io::Result<usize> {
        self.reader.recv_batch(bufs, lens).await
    }

    /// See [`TunWriter::send`].
    ///
    /// # Errors
    ///
    /// The OS refused the frame or the device failed.
    pub async fn send(&self, frame: &[u8]) -> io::Result<()> {
        self.writer.send(frame).await
    }

    /// See [`TunWriter::send_vectored`].
    ///
    /// # Errors
    ///
    /// The OS refused the frame or the device failed.
    pub async fn send_vectored(&self, frame: &[IoSlice<'_>]) -> io::Result<()> {
        self.writer.send_vectored(frame).await
    }

    /// See [`TunWriter::send_batch`].
    ///
    /// # Errors
    ///
    /// The first frame the OS refused; the frames before it were written.
    pub async fn send_batch<F: AsRef<[u8]> + Sync>(&self, frames: &[F]) -> io::Result<()> {
        self.writer.send_batch(frames).await
    }

    /// See [`TunWriter::try_send`].
    ///
    /// # Errors
    ///
    /// The OS refused the frame or the device failed.
    pub fn try_send(&self, frame: &[u8]) -> io::Result<bool> {
        self.writer.try_send(frame)
    }

    /// See [`TunWriter::try_send_vectored`].
    ///
    /// # Errors
    ///
    /// The OS refused the frame or the device failed.
    pub fn try_send_vectored(&self, frame: &[IoSlice<'_>]) -> io::Result<bool> {
        self.writer.try_send_vectored(frame)
    }

    /// The platform queue both halves share.
    #[cfg(feature = "tokio")]
    fn into_inner(self) -> Arc<imp::Queue> {
        self.reader.inner
    }
}

impl TunReader {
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

    /// Waits for one frame and reads it into `buf`, returning its length.
    /// `buf` should hold 65 535 bytes plus the virtio header; a shorter
    /// one truncates large frames.
    ///
    /// # Errors
    ///
    /// The device failed or was removed.
    pub async fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.recv(buf).await
    }

    /// Reads one frame if one is queued, without waiting: `None` when the
    /// queue is empty. After `None`, wait for readiness (see [`TunQueue`])
    /// before trying again.
    ///
    /// # Errors
    ///
    /// The device failed or was removed.
    pub fn try_recv(&mut self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        would_block_to_none(self.inner.read_now(buf))
    }

    /// The event Wintun sets when the receive ring has packets (owned by
    /// the session: wait on it, never close, set or reset it). Wait on it with `WaitForSingleObject`, `RegisterWaitForSingleObject`
    /// or a runtime's handle waiter whenever [`TunReader::try_recv`]
    /// returned `None`, then read again; it stays valid while `self` is
    /// borrowed.
    #[cfg(target_os = "windows")]
    #[must_use]
    pub fn read_event(&self) -> std::os::windows::io::BorrowedHandle<'_> {
        self.inner.read_event()
    }

    /// Waits for at least one frame, then reads as many as are queued into
    /// `bufs` (one frame per buffer, its length into `lens` at the same
    /// position) and returns how many it read.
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

impl TunWriter {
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
        self.inner.send_vectored(&[IoSlice::new(frame)]).await
    }

    /// Writes one frame given as slices (for [`FrameFormat::VirtioNet`],
    /// the header first), as [`Coalescer::io_slices`] hands them out.
    ///
    /// [`Coalescer::io_slices`]: super::packet::Coalescer::io_slices
    ///
    /// # Errors
    ///
    /// The OS refused the frame or the device failed.
    pub async fn send_vectored(&self, frame: &[IoSlice<'_>]) -> io::Result<()> {
        self.inner.send_vectored(frame).await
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

    /// Writes one frame if the queue takes it now, without waiting:
    /// `false` when it would block (wait for writability, see
    /// [`TunQueue`], and try again). Linux and macOS TUN queues almost
    /// never refuse; Wintun never waits and drops the frame when its ring
    /// is full, as a congested link would.
    ///
    /// # Errors
    ///
    /// The OS refused the frame or the device failed.
    pub fn try_send(&self, frame: &[u8]) -> io::Result<bool> {
        self.try_send_vectored(&[IoSlice::new(frame)])
    }

    /// [`TunWriter::try_send`] with the frame given as slices, as
    /// [`TunWriter::send_vectored`] takes it.
    ///
    /// # Errors
    ///
    /// The OS refused the frame or the device failed.
    pub fn try_send_vectored(&self, frame: &[IoSlice<'_>]) -> io::Result<bool> {
        would_block_to_none(self.inner.write_now(frame)).map(|sent| sent.is_some())
    }
}

/// After the first frame was read into `bufs[0]`, reads the queued ones
/// into the following buffers; returns how many buffers hold a frame.
fn fill_batch<B: AsMut<[u8]>>(
    bufs: &mut [B],
    lens: &mut [usize],
    mut try_recv: impl FnMut(&mut [u8]) -> io::Result<Option<usize>>,
) -> io::Result<usize> {
    let mut count = 1;
    for (buf, len) in bufs.iter_mut().zip(lens.iter_mut()).skip(1) {
        match try_recv(buf.as_mut())? {
            Some(read) => {
                *len = read;
                count += 1;
            }
            None => break,
        }
    }
    Ok(count)
}

/// `Ok(None)` for [`io::ErrorKind::WouldBlock`].
fn would_block_to_none<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
impl std::os::fd::AsFd for TunQueue {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.reader.inner.as_fd()
    }
}

#[cfg(unix)]
impl std::os::fd::AsFd for TunReader {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.inner.as_fd()
    }
}

#[cfg(unix)]
impl std::os::fd::AsFd for TunWriter {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.inner.as_fd()
    }
}

pub(crate) fn lookup_interface(name: &str) -> io::Result<Interface> {
    imp::lookup_interface(name)
}

pub(crate) fn interface_by_index(index: u32) -> io::Result<Interface> {
    imp::interface_by_index(index)
}

/// Why the tunnel device could not be created.
#[derive(Debug)]
#[non_exhaustive]
pub enum TunError {
    /// The name is empty, too long or contains NUL.
    InvalidName(String),
    /// The MTU is outside 576–65 535.
    InvalidMtu(u32),
    /// A system call failed (usually missing privileges).
    Os {
        /// What was being done.
        op: &'static str,
        /// Cause.
        source: io::Error,
    },
    /// `wintun.dll` could not be loaded (Windows).
    DriverLoad {
        /// Where it was looked for.
        location: String,
        /// Cause.
        source: io::Error,
    },
    /// The loaded `wintun.dll` lacks a function.
    DriverSymbol(&'static str),
}

impl TunError {
    pub(crate) const fn os(op: &'static str, source: io::Error) -> Self {
        Self::Os { op, source }
    }
}

impl fmt::Display for TunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName(name) => write!(f, "invalid interface name {name:?}"),
            Self::InvalidMtu(mtu) => write!(f, "MTU {mtu} outside 576-65535"),
            Self::Os { op, .. } => write!(f, "{op} failed"),
            Self::DriverLoad { location, .. } => write!(f, "cannot load {location}"),
            Self::DriverSymbol(symbol) => write!(f, "wintun.dll lacks {symbol}"),
        }
    }
}

impl std::error::Error for TunError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Os { source, .. } | Self::DriverLoad { source, .. } => Some(source),
            Self::InvalidName(_) | Self::InvalidMtu(_) | Self::DriverSymbol(_) => None,
        }
    }
}
