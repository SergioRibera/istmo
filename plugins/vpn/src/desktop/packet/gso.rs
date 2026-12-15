//! The virtio-net header the TUN device prepends with `IFF_VNET_HDR`, and
//! splitting the GSO super-packets it hands out into wire-sized packets with
//! complete checksums.
//!
//! With offloads enabled the kernel passes TCP (and, since Linux 6.2, UDP)
//! segments of up to 64 KiB in one read and leaves their transport checksum
//! partial. Packets leave the node as independent datagrams, so each one
//! must be a complete IP packet with a valid checksum: [`segment`] does both
//! in one pass over the payload.

use std::fmt;
use std::ops::Range;

use super::checksum::Checksum;
use super::ip::{IPV6_HEADER, IpHeader, ParseError, proto};

/// Size of `struct virtio_net_hdr` (no `num_buffers`).
pub const VNET_HDR_LEN: usize = 10;
/// Largest frame a read returns: virtio header plus a 64 KiB packet.
pub const MAX_FRAME: usize = VNET_HDR_LEN + 65_535;
/// TCP header flags.
pub const TCP_FIN: u8 = 0x01;
pub const TCP_SYN: u8 = 0x02;
pub const TCP_RST: u8 = 0x04;
pub const TCP_PSH: u8 = 0x08;
pub const TCP_ACK: u8 = 0x10;
pub const TCP_CWR: u8 = 0x80;

/// Segmentation the kernel asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GsoKind {
    /// One ordinary packet.
    None,
    /// TCP over IPv4 (`VIRTIO_NET_HDR_GSO_TCPV4`).
    TcpV4,
    /// TCP over IPv6 (`VIRTIO_NET_HDR_GSO_TCPV6`).
    TcpV6,
    /// UDP segmentation (`VIRTIO_NET_HDR_GSO_UDP_L4`), either family.
    UdpL4,
}

impl GsoKind {
    const NONE: u8 = 0;
    const TCPV4: u8 = 1;
    const TCPV6: u8 = 4;
    const UDP_L4: u8 = 5;
    /// `VIRTIO_NET_HDR_GSO_ECN`: the segments carry ECN; no work for us.
    const ECN: u8 = 0x80;

    const fn from_raw(raw: u8) -> Result<Self, GsoError> {
        match raw & !Self::ECN {
            Self::NONE => Ok(Self::None),
            Self::TCPV4 => Ok(Self::TcpV4),
            Self::TCPV6 => Ok(Self::TcpV6),
            Self::UDP_L4 => Ok(Self::UdpL4),
            other => Err(GsoError::Unsupported(other)),
        }
    }

    const fn raw(self) -> u8 {
        match self {
            Self::None => Self::NONE,
            Self::TcpV4 => Self::TCPV4,
            Self::TcpV6 => Self::TCPV6,
            Self::UdpL4 => Self::UDP_L4,
        }
    }
}

/// `struct virtio_net_hdr`, in host byte order (legacy virtio, which TUN
/// uses unless told otherwise).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioNetHdr {
    /// `VIRTIO_NET_HDR_F_NEEDS_CSUM`: the checksum at `csum_start +
    /// csum_offset` holds only the pseudo-header sum.
    pub needs_csum: bool,
    /// Segmentation requested.
    pub gso: GsoKind,
    /// Length of the headers copied into every segment.
    pub hdr_len: u16,
    /// Payload bytes per segment.
    pub gso_size: u16,
    /// Where checksumming starts (the transport header).
    pub csum_start: u16,
    /// Offset of the checksum field from `csum_start`.
    pub csum_offset: u16,
}

impl VirtioNetHdr {
    const F_NEEDS_CSUM: u8 = 1;

    /// Header for a packet that needs no work from the kernel.
    pub const PLAIN: Self = Self {
        needs_csum: false,
        gso: GsoKind::None,
        hdr_len: 0,
        gso_size: 0,
        csum_start: 0,
        csum_offset: 0,
    };

    /// Decodes the first [`VNET_HDR_LEN`] bytes of a frame.
    ///
    /// # Errors
    ///
    /// [`GsoError::Truncated`] for short frames, [`GsoError::Unsupported`]
    /// for segmentation types offloads never enable (UFO).
    pub fn decode(frame: &[u8]) -> Result<Self, GsoError> {
        let raw: &[u8; VNET_HDR_LEN] = frame
            .get(..VNET_HDR_LEN)
            .and_then(|h| h.try_into().ok())
            .ok_or(GsoError::Truncated)?;
        let word = |at: usize| u16::from_ne_bytes([raw[at], raw[at + 1]]);
        Ok(Self {
            needs_csum: raw[0] & Self::F_NEEDS_CSUM != 0,
            gso: GsoKind::from_raw(raw[1])?,
            hdr_len: word(2),
            gso_size: word(4),
            csum_start: word(6),
            csum_offset: word(8),
        })
    }

    /// The header as the kernel reads it.
    #[must_use]
    pub fn encode(&self) -> [u8; VNET_HDR_LEN] {
        let mut raw = [0u8; VNET_HDR_LEN];
        raw[0] = if self.needs_csum {
            Self::F_NEEDS_CSUM
        } else {
            0
        };
        raw[1] = self.gso.raw();
        raw[2..4].copy_from_slice(&self.hdr_len.to_ne_bytes());
        raw[4..6].copy_from_slice(&self.gso_size.to_ne_bytes());
        raw[6..8].copy_from_slice(&self.csum_start.to_ne_bytes());
        raw[8..10].copy_from_slice(&self.csum_offset.to_ne_bytes());
        raw
    }
}

/// Why a frame from the TUN device could not be turned into packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GsoError {
    /// Frame shorter than its headers.
    Truncated,
    /// Offsets in the virtio header do not match the packet.
    Mismatch,
    /// Segmentation type never enabled.
    Unsupported(u8),
    /// The IP header is malformed.
    Ip(ParseError),
}

impl fmt::Display for GsoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("frame truncated"),
            Self::Mismatch => f.write_str("virtio header does not match the packet"),
            Self::Unsupported(kind) => write!(f, "unsupported GSO type {kind}"),
            Self::Ip(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for GsoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Ip(error) => error.source(),
            Self::Truncated | Self::Mismatch | Self::Unsupported(_) => None,
        }
    }
}

impl From<ParseError> for GsoError {
    fn from(error: ParseError) -> Self {
        Self::Ip(error)
    }
}

/// Completes a partial checksum (`needs_csum`) in place.
///
/// # Errors
///
/// [`GsoError::Mismatch`] when the checksum offsets fall outside the packet.
pub fn complete_checksum(hdr: &VirtioNetHdr, packet: &mut [u8]) -> Result<(), GsoError> {
    if !hdr.needs_csum {
        return Ok(());
    }
    let start = usize::from(hdr.csum_start);
    let field = start + usize::from(hdr.csum_offset);
    if field + 2 > packet.len() {
        return Err(GsoError::Mismatch);
    }
    // The field already holds the pseudo-header sum: summing from
    // `csum_start` to the end includes it.
    let mut csum = Checksum::default().add_bytes(&packet[start..]).finish();
    // UDP (checksum at offset 6) never sends zero, which means "none".
    if hdr.csum_offset == 6 && csum == 0 {
        csum = 0xffff;
    }
    packet[field..field + 2].copy_from_slice(&csum.to_be_bytes());
    Ok(())
}

/// Progress of [`segment`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segmented {
    /// Bytes of `out` used.
    pub used: usize,
    /// Index of the first segment not written, when `out` or `emit` ran
    /// out of room; pass it back as `from` once there is room again.
    pub resume: Option<usize>,
}

/// Splits the GSO super-packet `packet` into segments of at most
/// `gso_size` payload bytes written back to back into `out`, starting with
/// segment `from`.
///
/// Each segment gets its IP length, IPv4 id and header
/// checksum, TCP sequence number and flags, UDP length and transport
/// checksum fixed up. `emit` receives the range of every segment in `out`
/// and returns whether it was taken; a refused segment, or one `out` has no
/// room for, stops segmentation with [`Segmented::resume`] set.
///
/// # Errors
///
/// [`GsoError`] when the packet or virtio header is inconsistent.
pub fn segment(
    hdr: &VirtioNetHdr,
    packet: &[u8],
    out: &mut [u8],
    from: usize,
    mut emit: impl FnMut(Range<usize>) -> bool,
) -> Result<Segmented, GsoError> {
    let ip = IpHeader::parse(packet)?;
    let l4 = usize::from(hdr.csum_start);
    let (protocol, l4_len) = match hdr.gso {
        GsoKind::None => return Err(GsoError::Mismatch),
        GsoKind::TcpV4 | GsoKind::TcpV6 => {
            let doff = packet.get(l4 + 12).ok_or(GsoError::Truncated)?;
            (proto::TCP, usize::from(doff >> 4) * 4)
        }
        GsoKind::UdpL4 => (proto::UDP, 8),
    };
    let v6 = ip.is_v6();
    let family_ok = match hdr.gso {
        GsoKind::TcpV4 => !v6,
        GsoKind::TcpV6 => v6,
        GsoKind::UdpL4 | GsoKind::None => true,
    };
    if !family_ok || l4 != ip.l4_offset || ip.protocol != protocol || l4_len < 8 {
        return Err(GsoError::Mismatch);
    }
    let hlen = l4 + l4_len;
    let gso_size = usize::from(hdr.gso_size);
    let payload = packet.get(hlen..ip.total_len).ok_or(GsoError::Truncated)?;
    if gso_size == 0 {
        return Err(GsoError::Mismatch);
    }
    // An empty payload still yields one (header-only) segment.
    let count = payload.len().div_ceil(gso_size).max(1);

    let header = &packet[..hlen];
    let first_seq = u32::from_be_bytes([
        header[l4 + 4],
        header[l4 + 5],
        header[l4 + 6],
        header[l4 + 7],
    ]);
    let first_id = u16::from_be_bytes([header[4], header[5]]);
    let mut pos = 0;
    for index in from..count {
        let chunk = payload
            .get(index * gso_size..((index + 1) * gso_size).min(payload.len()))
            .unwrap_or(&[]);
        let last = index + 1 == count;
        let seg_len = hlen + chunk.len();
        let Some(seg) = out.get_mut(pos..pos + seg_len) else {
            return Ok(Segmented {
                used: pos,
                resume: Some(index),
            });
        };
        seg[..hlen].copy_from_slice(header);
        seg[hlen..].copy_from_slice(chunk);
        SegmentFields {
            index,
            last,
            l4,
            protocol,
            first_id,
            first_seq,
            gso_size,
        }
        .fix(seg, &ip)?;

        if !emit(pos..pos + seg_len) {
            return Ok(Segmented {
                used: pos,
                resume: Some(index),
            });
        }
        pos += seg_len;
    }
    Ok(Segmented {
        used: pos,
        resume: None,
    })
}

/// Per-segment header values derived from the super-packet.
struct SegmentFields {
    index: usize,
    last: bool,
    l4: usize,
    protocol: u8,
    first_id: u16,
    first_seq: u32,
    gso_size: usize,
}

impl SegmentFields {
    /// Fixes lengths, id, sequence number, flags and checksums of `seg`,
    /// which holds the copied headers and this segment's payload.
    fn fix(&self, seg: &mut [u8], ip: &IpHeader) -> Result<(), GsoError> {
        let Self {
            index,
            last,
            l4,
            protocol,
            first_id,
            first_seq,
            gso_size,
        } = *self;
        let seg_len = seg.len();
        if ip.is_v6() {
            let payload_len =
                u16::try_from(seg_len - IPV6_HEADER).map_err(|_| GsoError::Mismatch)?;
            seg[4..6].copy_from_slice(&payload_len.to_be_bytes());
        } else {
            let total = u16::try_from(seg_len).map_err(|_| GsoError::Mismatch)?;
            seg[2..4].copy_from_slice(&total.to_be_bytes());
            #[expect(
                clippy::cast_possible_truncation,
                reason = "IPv4 ids wrap at 16 bits by definition"
            )]
            let id = first_id.wrapping_add(index as u16);
            seg[4..6].copy_from_slice(&id.to_be_bytes());
            seg[10..12].fill(0);
            let csum = Checksum::default().add_bytes(&seg[..l4]).finish();
            seg[10..12].copy_from_slice(&csum.to_be_bytes());
        }

        let l4_bytes = u32::try_from(seg_len - l4).map_err(|_| GsoError::Mismatch)?;
        let csum_field = if protocol == proto::TCP {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "sequence numbers wrap at 32 bits by definition"
            )]
            let seq = first_seq.wrapping_add((gso_size * index) as u32);
            seg[l4 + 4..l4 + 8].copy_from_slice(&seq.to_be_bytes());
            if !last {
                seg[l4 + 13] &= !(TCP_FIN | TCP_PSH);
            }
            if index > 0 {
                seg[l4 + 13] &= !TCP_CWR;
            }
            l4 + 16
        } else {
            let udp_len = u16::try_from(l4_bytes).map_err(|_| GsoError::Mismatch)?;
            seg[l4 + 4..l4 + 6].copy_from_slice(&udp_len.to_be_bytes());
            l4 + 6
        };
        seg[csum_field..csum_field + 2].fill(0);
        let mut csum = Checksum::default()
            .pseudo_header(ip.src, ip.dst, protocol, l4_bytes)
            .add_bytes(&seg[l4..])
            .finish();
        if protocol == proto::UDP && csum == 0 {
            csum = 0xffff;
        }
        seg[csum_field..csum_field + 2].copy_from_slice(&csum.to_be_bytes());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use super::*;
    use crate::desktop::packet::ip::tests::{checksums_valid, ipv4, ipv6, tcp, udp};

    fn partial(packet: &mut [u8], l4: usize, field: usize) {
        let header = IpHeader::parse(packet).unwrap();
        let len = u32::try_from(header.total_len - l4).unwrap();
        let sum = Checksum::default()
            .pseudo_header(header.src, header.dst, header.protocol, len)
            .fold();
        packet[l4 + field..l4 + field + 2].copy_from_slice(&sum.to_be_bytes());
    }

    fn split(hdr: &VirtioNetHdr, packet: &[u8]) -> Vec<Vec<u8>> {
        let mut out = vec![0u8; 4 * packet.len() + 1024];
        let mut ranges = Vec::new();
        let done = segment(hdr, packet, &mut out, 0, |range| {
            ranges.push(range);
            true
        })
        .unwrap();
        assert_eq!(done.resume, None);
        ranges.into_iter().map(|r| out[r].to_vec()).collect()
    }

    #[test]
    fn header_roundtrip() {
        let hdr = VirtioNetHdr {
            needs_csum: true,
            gso: GsoKind::TcpV6,
            hdr_len: 60,
            gso_size: 1400,
            csum_start: 40,
            csum_offset: 16,
        };
        assert_eq!(VirtioNetHdr::decode(&hdr.encode()), Ok(hdr));
        let mut ufo = hdr.encode();
        ufo[1] = 3;
        assert_eq!(VirtioNetHdr::decode(&ufo), Err(GsoError::Unsupported(3)));
    }

    #[test]
    fn completes_partial_tcp_checksum() {
        let mut packet = ipv4(
            Ipv4Addr::new(100, 64, 0, 1),
            Ipv4Addr::new(100, 64, 0, 2),
            proto::TCP,
            &tcp(1000, 80, 1, TCP_ACK, b"hello world"),
        );
        let reference = packet.clone();
        partial(&mut packet, 20, 16);
        assert!(!checksums_valid(&packet));
        let hdr = VirtioNetHdr {
            needs_csum: true,
            csum_start: 20,
            csum_offset: 16,
            ..VirtioNetHdr::PLAIN
        };
        complete_checksum(&hdr, &mut packet).unwrap();
        assert_eq!(packet, reference);
    }

    #[test]
    fn splits_tcp_v4_super_packet() {
        let payload: Vec<u8> = (0..4000u32).map(|i| (i % 251) as u8).collect();
        let mut packet = ipv4(
            Ipv4Addr::new(100, 64, 0, 1),
            Ipv4Addr::new(100, 64, 0, 2),
            proto::TCP,
            &tcp(1000, 80, 0xffff_ff00, TCP_ACK | TCP_PSH | TCP_CWR, &payload),
        );
        partial(&mut packet, 20, 16);
        let hdr = VirtioNetHdr {
            needs_csum: true,
            gso: GsoKind::TcpV4,
            hdr_len: 40,
            gso_size: 1460,
            csum_start: 20,
            csum_offset: 16,
        };
        let segments = split(&hdr, &packet);
        assert_eq!(segments.len(), 3);

        let mut rebuilt = Vec::new();
        for (i, seg) in segments.iter().enumerate() {
            assert!(checksums_valid(seg), "segment {i} checksums");
            let header = IpHeader::parse(seg).unwrap();
            assert_eq!(header.total_len, seg.len());
            let id = u16::from_be_bytes([seg[4], seg[5]]);
            assert_eq!(id, 0x1234 + u16::try_from(i).unwrap());
            let seq = u32::from_be_bytes([seg[24], seg[25], seg[26], seg[27]]);
            assert_eq!(
                seq,
                0xffff_ff00u32.wrapping_add(1460 * u32::try_from(i).unwrap())
            );
            let flags = seg[33];
            assert_eq!(flags & TCP_PSH != 0, i == 2, "PSH only on the last");
            assert_eq!(flags & TCP_CWR != 0, i == 0, "CWR only on the first");
            rebuilt.extend_from_slice(&seg[40..]);
        }
        assert_eq!(segments[2].len(), 40 + 4000 - 2 * 1460);
        assert_eq!(rebuilt, payload);
    }

    #[test]
    fn splits_tcp_v6_and_udp_l4() {
        let src = "fd00::1".parse::<Ipv6Addr>().unwrap();
        let dst = "fd00::2".parse::<Ipv6Addr>().unwrap();
        let payload = vec![7u8; 3000];
        let mut packet = ipv6(src, dst, proto::TCP, &tcp(1, 2, 10, TCP_ACK, &payload));
        partial(&mut packet, 40, 16);
        let hdr = VirtioNetHdr {
            needs_csum: true,
            gso: GsoKind::TcpV6,
            hdr_len: 60,
            gso_size: 1000,
            csum_start: 40,
            csum_offset: 16,
        };
        let segments = split(&hdr, &packet);
        assert_eq!(segments.len(), 3);
        assert!(
            segments
                .iter()
                .all(|s| checksums_valid(s) && s.len() == 1060)
        );

        let mut packet = ipv6(src, dst, proto::UDP, &udp(5000, 443, &vec![1u8; 2500]));
        partial(&mut packet, 40, 6);
        let hdr = VirtioNetHdr {
            needs_csum: true,
            gso: GsoKind::UdpL4,
            hdr_len: 48,
            gso_size: 1200,
            csum_start: 40,
            csum_offset: 6,
        };
        let segments = split(&hdr, &packet);
        let lens: Vec<usize> = segments.iter().map(Vec::len).collect();
        assert_eq!(lens, vec![1248, 1248, 148]);
        for seg in &segments {
            assert!(checksums_valid(seg));
            let udp_len = u16::from_be_bytes([seg[44], seg[45]]);
            assert_eq!(usize::from(udp_len), seg.len() - 40);
        }
    }

    #[test]
    fn rejects_inconsistent_headers_and_resumes_when_full() {
        let packet = ipv4(
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::LOCALHOST,
            proto::TCP,
            &tcp(1, 2, 3, TCP_ACK, &[0; 100]),
        );
        let hdr = VirtioNetHdr {
            needs_csum: true,
            gso: GsoKind::TcpV6,
            hdr_len: 40,
            gso_size: 10,
            csum_start: 20,
            csum_offset: 16,
        };
        let mut out = vec![0u8; 4096];
        assert_eq!(
            segment(&hdr, &packet, &mut out, 0, |_| true),
            Err(GsoError::Mismatch)
        );
        let hdr = VirtioNetHdr {
            gso: GsoKind::TcpV4,
            ..hdr
        };
        // Room for four segments of 50 bytes.
        let first = segment(&hdr, &packet, &mut out[..230], 0, |_| true).unwrap();
        assert_eq!(
            first,
            Segmented {
                used: 200,
                resume: Some(4)
            }
        );
        let mut taken = 0;
        let second = segment(&hdr, &packet, &mut out, 4, |_| {
            taken += 1;
            taken <= 3
        })
        .unwrap();
        assert_eq!(
            second,
            Segmented {
                used: 150,
                resume: Some(7)
            }
        );
        let rest = segment(&hdr, &packet, &mut out, 7, |_| true).unwrap();
        assert_eq!(
            rest,
            Segmented {
                used: 150,
                resume: None
            }
        );
        let seq = u32::from_be_bytes([out[24], out[25], out[26], out[27]]);
        assert_eq!(seq, 3 + 70);
    }
}
