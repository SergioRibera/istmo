//! Packet work at the tunnel boundary, shared by every platform.
//!
//! Pure Rust, built on every target whatever the cargo features: the
//! mobile packet tunnel and the desktop tunnel device use the same code.
//! IP header views, internet checksums, and the virtio-net header of an
//! offloading Linux TUN device with the two directions of segmentation
//! offload done in user space:
//!
//! * [`gso::segment`] splits the up to 64 KiB TCP / UDP super-packets a
//!   `desktop::FrameFormat::VirtioNet` queue reads into wire-sized packets
//!   with complete checksums;
//! * [`gro::Coalescer`] groups consecutive segments of one flow into one
//!   super-packet frame for a single vectored write, so the kernel walks
//!   its stack once per frame instead of once per packet.

pub mod checksum;
pub mod gro;
pub mod gso;
pub mod ip;

pub use gro::{CoalesceConfig, Coalescer, Packets};
pub use gso::{GsoError, GsoKind, Segmented, VNET_HDR_LEN, VirtioNetHdr};
pub use ip::{Fragment, IpHeader, ParseError, Ports};
