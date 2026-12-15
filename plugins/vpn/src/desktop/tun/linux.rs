//! Linux TUN device with virtio-net headers and offloads.
//!
//! Each queue is a non-blocking `/dev/net/tun` descriptor attached with
//! `IFF_TUN | IFF_NO_PI` (plus `IFF_VNET_HDR` with offloads and
//! `IFF_MULTI_QUEUE` for more than one queue), driven by `async-io` or by
//! the caller's reactor.
//! Offloads (`TUNSETOFFLOAD`): checksum, TSO4/TSO6 and, from Linux 6.2,
//! USO4/USO6, falling back to fewer when the kernel refuses. The interface
//! lives as long as a queue is open; closing the last one removes it with
//! its addresses and routes.

use std::fs::{File, OpenOptions};
use std::io::{self, IoSlice, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::os::unix::fs::OpenOptionsExt;

use super::unix::{IfReq, QueueFd, set_mtu};
use super::{Created, FrameFormat, Offloads, QueueDiscipline, TunConfig, TunError};
use crate::desktop::link::Rtnetlink;
use crate::desktop::packet::VNET_HDR_LEN;

pub(super) use super::unix::{interface_by_index, lookup_interface};

const CLONE_DEVICE: &str = "/dev/net/tun";
const DEFAULT_NAME: &str = "istmo%d";

/// One queue's descriptor.
pub(crate) struct Queue {
    fd: QueueFd,
}

pub(super) fn create(config: &TunConfig) -> Result<Created, TunError> {
    let mut name = config.name_hint().unwrap_or(DEFAULT_NAME).to_owned();
    let queues = config.queue_count().get();
    let multi = queues > 1;
    let vnet = config.wants_offload();
    let mut files = Vec::with_capacity(queues);
    for _ in 0..queues {
        let (file, actual) = attach(&name, multi, vnet)?;
        // Later queues attach to the name the kernel chose.
        name = actual;
        files.push(file);
    }
    let first = files
        .first()
        .ok_or_else(|| TunError::InvalidName(name.clone()))?;
    let offloads = if vnet {
        set_vnet_hdr_len(first)?;
        negotiate_offloads(first)?
    } else {
        Offloads::default()
    };
    set_mtu(&name, config.mtu_value()).map_err(|source| TunError::os("SIOCSIFMTU", source))?;
    let interface =
        lookup_interface(&name).map_err(|source| TunError::os("if_nametoindex", source))?;
    let qdisc_replaced = match config.qdisc() {
        QueueDiscipline::NoQueue => match Rtnetlink::open()
            .and_then(|mut netlink| netlink.set_root_noqueue(interface.index()))
        {
            Ok(()) => true,
            Err(error) => {
                tracing::debug!(%interface, %error, "keeping the system qdisc: noqueue refused");
                false
            }
        },
        QueueDiscipline::System => false,
    };
    let queues = files
        .into_iter()
        .map(|file| Queue {
            fd: QueueFd::new(file),
        })
        .collect();
    Ok(Created {
        interface,
        offloads,
        format: if vnet {
            FrameFormat::VirtioNet
        } else {
            FrameFormat::Ip
        },
        qdisc_replaced,
        queues,
    })
}

fn attach(name: &str, multi_queue: bool, vnet: bool) -> Result<(File, String), TunError> {
    let mut request = IfReq::new(name).map_err(|_| TunError::InvalidName(name.to_owned()))?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(CLONE_DEVICE)
        .map_err(|source| TunError::os("open /dev/net/tun", source))?;
    let mut flags = libc::IFF_TUN | libc::IFF_NO_PI;
    if vnet {
        flags |= libc::IFF_VNET_HDR;
    }
    if multi_queue {
        flags |= libc::IFF_MULTI_QUEUE;
    }
    let flags =
        libc::c_short::try_from(flags).map_err(|_| TunError::InvalidName(name.to_owned()))?;
    request.data[..2].copy_from_slice(&flags.to_ne_bytes());
    // SAFETY: `file` is an open descriptor of the TUN clone device and
    // `request` is a live, writable `struct ifreq` for the duration of the
    // call; the kernel writes the chosen interface name back into it.
    let rc = unsafe { libc::ioctl(file.as_raw_fd(), libc::TUNSETIFF, &raw mut request) };
    if rc < 0 {
        return Err(TunError::os("TUNSETIFF", io::Error::last_os_error()));
    }
    Ok((file, request.name()))
}

fn set_vnet_hdr_len(file: &File) -> Result<(), TunError> {
    let len: libc::c_int = 10;
    debug_assert_eq!(usize::try_from(len).ok(), Some(VNET_HDR_LEN));
    // SAFETY: valid descriptor; the kernel reads one `int` through the
    // pointer, which points to a live local.
    let rc = unsafe { libc::ioctl(file.as_raw_fd(), libc::TUNSETVNETHDRSZ, &raw const len) };
    if rc < 0 {
        return Err(TunError::os("TUNSETVNETHDRSZ", io::Error::last_os_error()));
    }
    Ok(())
}

fn set_offload(file: &File, flags: libc::c_uint) -> io::Result<()> {
    // SAFETY: valid descriptor; TUNSETOFFLOAD takes its flags by value.
    let rc = unsafe {
        libc::ioctl(
            file.as_raw_fd(),
            libc::TUNSETOFFLOAD,
            libc::c_ulong::from(flags),
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Asks for the most offloads the kernel accepts: USO only exists since
/// Linux 6.2 and older kernels answer `EINVAL`.
fn negotiate_offloads(file: &File) -> Result<Offloads, TunError> {
    let tso = libc::TUN_F_CSUM | libc::TUN_F_TSO4 | libc::TUN_F_TSO6;
    let attempts = [
        (
            tso | libc::TUN_F_USO4 | libc::TUN_F_USO6,
            Offloads {
                csum: true,
                tso: true,
                uso: true,
            },
        ),
        (
            tso,
            Offloads {
                csum: true,
                tso: true,
                uso: false,
            },
        ),
        (
            libc::TUN_F_CSUM,
            Offloads {
                csum: true,
                tso: false,
                uso: false,
            },
        ),
        (0, Offloads::default()),
    ];
    let mut last = None;
    for (flags, offloads) in attempts {
        match set_offload(file, flags) {
            Ok(()) => return Ok(offloads),
            Err(error) => last = Some(error),
        }
    }
    Err(TunError::os(
        "TUNSETOFFLOAD",
        last.unwrap_or_else(|| io::Error::from(io::ErrorKind::Unsupported)),
    ))
}

impl Queue {
    pub(super) async fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.fd.reactor()?.read_with(|_| self.read_now(buf)).await
    }

    /// One frame, or [`io::ErrorKind::WouldBlock`] when none is queued.
    pub(super) fn read_now(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.fd.file().read(buf)
    }

    pub(super) async fn send_vectored(&self, frame: &[IoSlice<'_>]) -> io::Result<()> {
        self.fd
            .reactor()?
            .write_with(|_| self.write_now(frame))
            .await
    }

    /// Writes one frame, or fails with [`io::ErrorKind::WouldBlock`] when
    /// the queue cannot take it now. TUN writes are atomic: one frame per
    /// call, all or nothing.
    pub(super) fn write_now(&self, frame: &[IoSlice<'_>]) -> io::Result<()> {
        self.fd.file().write_vectored(frame).map(drop)
    }

    pub(super) fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}
