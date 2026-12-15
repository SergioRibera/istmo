//! The tunnel device: a TUN interface the OS routes packets into, read and
//! written as frames by one task per queue.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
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
use std::sync::Arc;

#[cfg(target_os = "linux")]
use linux as imp;
#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(target_os = "windows")]
use windows as imp;

use super::Interface;
use super::packet::CoalesceConfig;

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
    #[cfg(target_os = "windows")]
    wintun: WintunOptions,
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
        Ok(Self {
            interface: created.interface,
            mtu: config.mtu_value(),
            offloads,
            format,
            queues: created
                .queues
                .into_iter()
                .map(|inner| TunQueue::new(inner, format, offloads))
                .collect(),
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

/// What a platform backend created.
pub(crate) struct Created {
    pub(crate) interface: Interface,
    pub(crate) offloads: Offloads,
    pub(crate) format: FrameFormat,
    pub(crate) queues: Vec<imp::Queue>,
}

/// One queue of a [`Tun`]: its reader and its writer.
///
/// Reads take `&mut self`, so one queue has exactly one reader; writes take
/// `&self`. [`TunQueue::split`] separates the two for a reading task and
/// any number of writing tasks ([`TunWriter`] is `Clone`, [`TunReader`]
/// is not). Reads return whole frames; writes are one frame each and never
/// partial.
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

    /// Reads one frame if one is queued, without waiting.
    ///
    /// # Errors
    ///
    /// The device failed or was removed.
    pub fn try_recv(&mut self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        self.inner.try_recv(buf)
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
        let mut slots = bufs.iter_mut().zip(lens.iter_mut());
        let Some((first, first_len)) = slots.next() else {
            return Ok(0);
        };
        *first_len = self.recv(first.as_mut()).await?;
        let mut count = 1;
        for (buf, len) in slots {
            match self.try_recv(buf.as_mut())? {
                Some(read) => {
                    *len = read;
                    count += 1;
                }
                None => break,
            }
        }
        Ok(count)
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
