//! Coalescing packets on their way into the TUN device (GRO done in user
//! space).
//!
//! Consecutive TCP segments of one flow, and same-sized UDP datagrams of
//! one flow when the kernel accepts UDP segmentation, become one GSO
//! super-packet. The kernel then walks its stack once per
//! super-packet instead of once per wire packet, which is what bounds a
//! single TCP flow through a TUN device.
//!
//! Nothing is copied: [`Coalescer::plan`] groups the packets of a
//! [`Packets`] list, builds the patched headers of each group in a small arena,
//! and [`Coalescer::io_slices`] hands out the header and the payloads of a
//! frame for one vectored write.

use std::io::IoSlice;

use super::checksum::Checksum;
use super::gso::{GsoKind, TCP_ACK, TCP_PSH, VNET_HDR_LEN, VirtioNetHdr};
use super::ip::{IPV4_HEADER, IPV6_HEADER, IpHeader, proto};

/// Segments per super-packet, as Linux GRO allows.
pub const MAX_SEGMENTS: usize = 64;
/// Vectored-write slices one frame may need: header, first payload and the
/// payload of every other segment.
pub const MAX_IOV: usize = MAX_SEGMENTS + 1;
/// The largest IP packet a super-packet may become.
const MAX_PACKET: usize = 65_535;
const END: u32 = u32::MAX;
const ZERO_HEADER: [u8; VNET_HDR_LEN] = [0; VNET_HDR_LEN];

/// Packets indexed from zero, as [`Coalescer`] reads them: a slice of
/// buffers, or an application's own packet batch.
pub trait Packets {
    /// Number of packets.
    fn len(&self) -> usize;

    /// Packet `index`, `None` past the end.
    fn packet(&self, index: usize) -> Option<&[u8]>;

    /// Whether there is no packet.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl<T: AsRef<[u8]>> Packets for [T] {
    fn len(&self) -> usize {
        <[T]>::len(self)
    }

    fn packet(&self, index: usize) -> Option<&[u8]> {
        self.get(index).map(AsRef::as_ref)
    }
}

impl<T: AsRef<[u8]>> Packets for Vec<T> {
    fn len(&self) -> usize {
        Self::len(self)
    }

    fn packet(&self, index: usize) -> Option<&[u8]> {
        self.get(index).map(AsRef::as_ref)
    }
}

/// What may be coalesced; mirrors the offloads the TUN device accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CoalesceConfig {
    /// TCP segments (needs `TUN_F_TSO4` / `TUN_F_TSO6`).
    pub tcp: bool,
    /// UDP datagrams (needs `TUN_F_USO4` / `TUN_F_USO6`).
    pub udp: bool,
}

/// Plans the frames written to the TUN device for a batch of inbound
/// packets. Reused across batches; allocates only when a batch is larger
/// than any before.
#[derive(Debug, Default)]
pub struct Coalescer {
    config: CoalesceConfig,
    groups: Vec<Group>,
    /// Indices of groups that may still grow.
    open: Vec<u32>,
    /// Next packet of the same group, per packet index.
    next: Vec<u32>,
    headers: Vec<u8>,
    frames: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Tcp,
    Udp,
}

#[derive(Debug, Clone, Copy)]
struct Group {
    kind: Kind,
    v6: bool,
    first: u32,
    last: u32,
    count: u32,
    /// IP plus transport header length.
    hlen: u32,
    l4: u32,
    gso_size: u32,
    payload: u32,
    next_seq: u32,
    psh: bool,
    flow: u64,
    /// Start of the patched header in `headers` (when `count > 1`).
    header_at: u32,
}

/// A TCP or UDP packet as the coalescer sees it.
#[derive(Debug, Clone, Copy)]
struct Candidate {
    kind: Kind,
    v6: bool,
    flow: u64,
    hlen: u32,
    l4: u32,
    payload: u32,
    seq: u32,
    flags: u8,
    /// Plain data segment: may start or join a group.
    mergeable: bool,
}

impl Coalescer {
    /// Coalescer for what the device accepts.
    #[must_use]
    pub fn new(config: CoalesceConfig) -> Self {
        Self {
            config,
            ..Self::default()
        }
    }

    /// Groups the packets of `batch` into frames, in arrival order per
    /// flow. Every packet must be a valid IP packet with correct checksums.
    pub fn plan<B: Packets + ?Sized>(&mut self, batch: &B) {
        self.groups.clear();
        self.open.clear();
        self.headers.clear();
        self.frames.clear();
        self.next.clear();
        self.next.resize(batch.len(), END);

        for position in 0..batch.len() {
            let packet = batch.packet(position).unwrap_or(&[]);
            let index = u32::try_from(position).unwrap_or(END);
            let Some(candidate) = self.candidate(packet) else {
                self.push_single(index);
                continue;
            };
            if let Some(position) = self.open_group_of(batch, packet, &candidate) {
                let group_index = self.open[position];
                if self.try_append(batch, group_index, index, packet, &candidate) {
                    continue;
                }
                // Same flow but not contiguous: close it so nothing later in
                // the batch overtakes this packet.
                self.open.swap_remove(position);
            }
            if candidate.mergeable {
                self.start_group(index, &candidate);
            } else {
                self.push_single(index);
            }
        }
        self.build_headers(batch);
    }

    /// Number of frames planned.
    #[must_use]
    pub const fn frames(&self) -> usize {
        self.frames.len()
    }

    /// Fills `out` with the slices of frame `frame` (virtio header first)
    /// and returns how many it used.
    pub fn io_slices<'a, B: Packets + ?Sized>(
        &'a self,
        batch: &'a B,
        frame: usize,
        out: &mut [IoSlice<'a>; MAX_IOV],
    ) -> usize {
        let Some(group) = self
            .frames
            .get(frame)
            .and_then(|&g| self.groups.get(g as usize))
        else {
            return 0;
        };
        let packet = |index: u32| batch.packet(index as usize).unwrap_or(&[]);
        if group.count == 1 {
            out[0] = IoSlice::new(&ZERO_HEADER);
            out[1] = IoSlice::new(packet(group.first));
            return 2;
        }
        let header_start = group.header_at as usize;
        let header_end = header_start + VNET_HDR_LEN + group.hlen as usize;
        out[0] = IoSlice::new(self.headers.get(header_start..header_end).unwrap_or(&[]));
        let mut used = 1;
        let mut member = group.first;
        while member != END && used < MAX_IOV {
            let bytes = packet(member);
            out[used] = IoSlice::new(bytes.get(group.hlen as usize..).unwrap_or(&[]));
            used += 1;
            member = self.next.get(member as usize).copied().unwrap_or(END);
        }
        used
    }

    fn push_single(&mut self, index: u32) {
        let group = u32::try_from(self.groups.len()).unwrap_or(END);
        self.groups.push(Group {
            kind: Kind::Udp,
            v6: false,
            first: index,
            last: index,
            count: 1,
            hlen: 0,
            l4: 0,
            gso_size: 0,
            payload: 0,
            next_seq: 0,
            psh: false,
            flow: 0,
            header_at: 0,
        });
        self.frames.push(group);
    }

    fn start_group(&mut self, index: u32, candidate: &Candidate) {
        let group = u32::try_from(self.groups.len()).unwrap_or(END);
        let closes_now = candidate.flags & TCP_PSH != 0;
        self.groups.push(Group {
            kind: candidate.kind,
            v6: candidate.v6,
            first: index,
            last: index,
            count: 1,
            hlen: candidate.hlen,
            l4: candidate.l4,
            gso_size: candidate.payload,
            payload: candidate.payload,
            next_seq: candidate.seq.wrapping_add(candidate.payload),
            psh: closes_now,
            flow: candidate.flow,
            header_at: 0,
        });
        self.frames.push(group);
        if !closes_now {
            self.open.push(group);
        }
    }

    /// Position in `open` of the open group of `packet`'s flow.
    fn open_group_of<B: Packets + ?Sized>(
        &self,
        batch: &B,
        packet: &[u8],
        candidate: &Candidate,
    ) -> Option<usize> {
        self.open.iter().position(|&g| {
            self.groups.get(g as usize).is_some_and(|group| {
                group.flow == candidate.flow
                    && group.kind == candidate.kind
                    && group.v6 == candidate.v6
                    && batch
                        .packet(group.first as usize)
                        .is_some_and(|first| same_flow(first, packet, candidate))
            })
        })
    }

    fn try_append<B: Packets + ?Sized>(
        &mut self,
        batch: &B,
        group_index: u32,
        index: u32,
        packet: &[u8],
        candidate: &Candidate,
    ) -> bool {
        let Some(group) = self.groups.get(group_index as usize).copied() else {
            return false;
        };
        let Some(first) = batch.packet(group.first as usize) else {
            return false;
        };
        let fits = candidate.mergeable
            && (group.count as usize) < MAX_SEGMENTS
            && candidate.hlen == group.hlen
            && candidate.payload <= group.gso_size
            && (group.hlen + group.payload + candidate.payload) as usize <= MAX_PACKET
            && (candidate.kind == Kind::Udp || candidate.seq == group.next_seq)
            && same_headers(first, packet, &group);
        if !fits {
            return false;
        }
        if let Some(slot) = self.next.get_mut(group.last as usize) {
            *slot = index;
        }
        let psh = candidate.flags & TCP_PSH != 0;
        let closes = psh || candidate.payload < group.gso_size;
        if let Some(group) = self.groups.get_mut(group_index as usize) {
            group.last = index;
            group.count += 1;
            group.payload += candidate.payload;
            group.next_seq = group.next_seq.wrapping_add(candidate.payload);
            group.psh |= psh;
        }
        if closes {
            self.open.retain(|&g| g != group_index);
        }
        true
    }

    fn candidate(&self, packet: &[u8]) -> Option<Candidate> {
        let ip = IpHeader::parse(packet).ok()?;
        let v6 = ip.is_v6();
        let kind = match ip.protocol {
            proto::TCP if self.config.tcp => Kind::Tcp,
            proto::UDP if self.config.udp => Kind::Udp,
            _ => return None,
        };
        // Plain headers only: no IPv4 options or fragments, no IPv6
        // extension headers, IPv4 with DF so ids need not be continued.
        let plain_ip = if v6 {
            ip.l4_offset == IPV6_HEADER
        } else {
            let frag = u16::from_be_bytes([packet[6], packet[7]]);
            ip.l4_offset == IPV4_HEADER && frag == 0x4000
        };
        let l4 = ip.l4(packet);
        let (l4_len, seq, flags) = match kind {
            Kind::Tcp => {
                let doff = usize::from(*l4.get(12)? >> 4) * 4;
                let seq = u32::from_be_bytes(l4.get(4..8)?.try_into().ok()?);
                (doff, seq, *l4.get(13)?)
            }
            Kind::Udp => (8, 0, 0),
        };
        if l4_len < 8 || l4.len() < l4_len || ip.total_len != packet.len() {
            return None;
        }
        let payload = u32::try_from(l4.len() - l4_len).ok()?;
        let data_flags = match kind {
            Kind::Tcp => flags & !TCP_PSH == TCP_ACK,
            Kind::Udp => true,
        };
        Some(Candidate {
            kind,
            v6,
            flow: flow_hash(packet, ip.l4_offset, v6),
            hlen: u32::try_from(ip.l4_offset + l4_len).ok()?,
            l4: u32::try_from(ip.l4_offset).ok()?,
            payload,
            seq,
            flags,
            mergeable: plain_ip && data_flags && payload > 0,
        })
    }

    fn build_headers<B: Packets + ?Sized>(&mut self, batch: &B) {
        for group in &mut self.groups {
            if group.count < 2 {
                continue;
            }
            let Some(first) = batch.packet(group.first as usize) else {
                continue;
            };
            let hlen = group.hlen as usize;
            let l4 = group.l4 as usize;
            let total = hlen + group.payload as usize;
            let Some(header) = first.get(..hlen) else {
                continue;
            };
            let (Ok(total16), Ok(hlen16), Ok(l4_16), Ok(gso16)) = (
                u16::try_from(total),
                u16::try_from(hlen),
                u16::try_from(l4),
                u16::try_from(group.gso_size),
            ) else {
                continue;
            };
            let (gso, csum_offset, protocol) = match (group.kind, group.v6) {
                (Kind::Tcp, false) => (GsoKind::TcpV4, 16, proto::TCP),
                (Kind::Tcp, true) => (GsoKind::TcpV6, 16, proto::TCP),
                (Kind::Udp, _) => (GsoKind::UdpL4, 6, proto::UDP),
            };
            let vnet = VirtioNetHdr {
                needs_csum: true,
                gso,
                hdr_len: hlen16,
                gso_size: gso16,
                csum_start: l4_16,
                csum_offset,
            };
            group.header_at = u32::try_from(self.headers.len()).unwrap_or(0);
            self.headers.extend_from_slice(&vnet.encode());
            let start = self.headers.len();
            self.headers.extend_from_slice(header);
            let out = &mut self.headers[start..];

            let Ok(ip) = IpHeader::parse(first) else {
                continue;
            };
            if group.v6 {
                out[4..6].copy_from_slice(&(total16 - 40).to_be_bytes());
            } else {
                out[2..4].copy_from_slice(&total16.to_be_bytes());
                out[10..12].fill(0);
                let csum = Checksum::default().add_bytes(&out[..l4]).finish();
                out[10..12].copy_from_slice(&csum.to_be_bytes());
            }
            let l4_len = total16 - l4_16;
            if group.kind == Kind::Tcp && group.psh {
                out[l4 + 13] |= TCP_PSH;
            }
            if group.kind == Kind::Udp {
                out[l4 + 4..l4 + 6].copy_from_slice(&l4_len.to_be_bytes());
            }
            // Partial checksum: the pseudo-header sum over the whole
            // super-packet, folded and not complemented; the kernel
            // finishes it per segment.
            let partial = Checksum::default()
                .pseudo_header(ip.src, ip.dst, protocol, u32::from(l4_len))
                .fold();
            let field = l4 + usize::from(csum_offset);
            out[field..field + 2].copy_from_slice(&partial.to_be_bytes());
        }
    }
}

/// Cheap hash of addresses and ports to skip most non-matching groups.
fn flow_hash(packet: &[u8], l4: usize, v6: bool) -> u64 {
    let addrs = if v6 {
        packet.get(8..40)
    } else {
        packet.get(12..20)
    }
    .unwrap_or(&[]);
    let ports = packet.get(l4..l4 + 4).unwrap_or(&[]);
    // FNV-1a: deterministic, no allocation, good enough for a handful of
    // flows per batch (equality is always checked on the bytes).
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in addrs.iter().chain(ports) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Same addresses and ports.
fn same_flow(first: &[u8], packet: &[u8], candidate: &Candidate) -> bool {
    let l4 = candidate.l4 as usize;
    let addrs = if candidate.v6 { 8..40 } else { 12..20 };
    first.get(addrs.clone()) == packet.get(addrs) && first.get(l4..l4 + 4) == packet.get(l4..l4 + 4)
}

/// Everything a segment of `group` must share with its first packet besides
/// addresses and ports: IP fields other than lengths, id and checksum, and
/// for TCP the ack number, data offset, flags (PSH aside), window and
/// options.
fn same_headers(first: &[u8], packet: &[u8], group: &Group) -> bool {
    let eq = |range: std::ops::Range<usize>| first.get(range.clone()) == packet.get(range);
    let ip_same = if group.v6 {
        eq(0..4) && eq(6..8)
    } else {
        eq(0..2) && eq(6..10)
    };
    if !ip_same {
        return false;
    }
    let l4 = group.l4 as usize;
    let hlen = group.hlen as usize;
    match group.kind {
        Kind::Udp => true,
        Kind::Tcp => {
            let flags = |p: &[u8]| p.get(l4 + 13).map(|f| f & !TCP_PSH);
            eq(l4 + 8..l4 + 13)
                && flags(first) == flags(packet)
                && eq(l4 + 14..l4 + 16)
                && eq(l4 + 20..hlen)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use super::*;
    use crate::desktop::packet::gso::{TCP_FIN, segment};
    use crate::desktop::packet::ip::tests::{checksums_valid, ipv4, ipv6, tcp, udp};

    /// TCP over IPv4 whose IPv4 id follows the sequence number, the way a
    /// sender numbers consecutive segments.
    fn v4_tcp(src_port: u16, seq: u32, flags: u8, payload: &[u8]) -> Vec<u8> {
        let mut packet = ipv4(
            Ipv4Addr::new(100, 64, 0, 9),
            Ipv4Addr::new(100, 64, 0, 1),
            proto::TCP,
            &tcp(src_port, 80, seq, flags, payload),
        );
        let id = u16::try_from(seq / 100 % 60_000).unwrap();
        packet[4..6].copy_from_slice(&id.to_be_bytes());
        packet[10..12].fill(0);
        let csum = Checksum::default().add_bytes(&packet[..20]).finish();
        packet[10..12].copy_from_slice(&csum.to_be_bytes());
        packet
    }

    fn frame_bytes(coalescer: &Coalescer, batch: &Vec<Vec<u8>>, frame: usize) -> Vec<u8> {
        let mut slices = [IoSlice::new(&[]); MAX_IOV];
        let used = coalescer.io_slices(batch, frame, &mut slices);
        slices[..used]
            .iter()
            .flat_map(|s| s.iter().copied())
            .collect()
    }

    /// Feeds a frame back through the TUN read path: segmenting it must
    /// give back exactly the original packets.
    fn resegment(frame: &[u8]) -> Vec<Vec<u8>> {
        let hdr = VirtioNetHdr::decode(frame).unwrap();
        let packet = &frame[VNET_HDR_LEN..];
        if hdr.gso == GsoKind::None {
            return vec![packet.to_vec()];
        }
        let mut out = vec![0u8; MAX_SEGMENTS * 80 + packet.len()];
        let mut ranges = Vec::new();
        segment(&hdr, packet, &mut out, 0, |r| {
            ranges.push(r);
            true
        })
        .unwrap();
        ranges.into_iter().map(|r| out[r].to_vec()).collect()
    }

    #[test]
    fn coalesces_contiguous_tcp_segments_per_flow() {
        let mut batch: Vec<Vec<u8>> = Vec::new();
        let packets = [
            v4_tcp(1, 1000, TCP_ACK, &[1; 100]),
            v4_tcp(2, 5000, TCP_ACK, &[2; 100]),
            v4_tcp(1, 1100, TCP_ACK, &[3; 100]),
            v4_tcp(1, 1200, TCP_ACK | TCP_PSH, &[4; 60]),
            v4_tcp(1, 1260, TCP_ACK, &[5; 100]),
            v4_tcp(2, 5100, TCP_ACK | TCP_FIN, &[]),
        ];
        for packet in &packets {
            batch.push(packet.clone());
        }
        let mut coalescer = Coalescer::new(CoalesceConfig {
            tcp: true,
            udp: false,
        });
        coalescer.plan(&batch);
        // Flow 1: [0, 2, 3] (PSH closes), then [4]; flow 2: [1], FIN [5].
        assert_eq!(coalescer.frames(), 4);

        let first = frame_bytes(&coalescer, &batch, 0);
        let hdr = VirtioNetHdr::decode(&first).unwrap();
        assert_eq!(hdr.gso, GsoKind::TcpV4);
        assert_eq!(hdr.gso_size, 100);
        assert_eq!(hdr.hdr_len, 40);
        assert_eq!(first.len(), VNET_HDR_LEN + 40 + 260);
        let back = resegment(&first);
        assert_eq!(
            back,
            vec![packets[0].clone(), packets[2].clone(), packets[3].clone()]
        );

        let order: Vec<Vec<Vec<u8>>> = (0..coalescer.frames())
            .map(|f| resegment(&frame_bytes(&coalescer, &batch, f)))
            .collect();
        assert_eq!(order[1], vec![packets[1].clone()]);
        assert_eq!(order[2], vec![packets[4].clone()]);
        assert_eq!(order[3], vec![packets[5].clone()]);
    }

    #[test]
    fn gaps_and_header_changes_split_groups() {
        let mut batch: Vec<Vec<u8>> = Vec::new();
        let mut changed_window = v4_tcp(1, 1200, TCP_ACK, &[0; 100]);
        changed_window[34] ^= 1;
        crate::desktop::packet::ip::tests::fill_l4_checksum(&mut changed_window);
        for packet in [
            v4_tcp(1, 1000, TCP_ACK, &[0; 100]),
            v4_tcp(1, 1100, TCP_ACK, &[0; 100]),
            changed_window,
            v4_tcp(1, 9999, TCP_ACK, &[0; 100]),
        ] {
            batch.push(packet);
        }
        let mut coalescer = Coalescer::new(CoalesceConfig {
            tcp: true,
            udp: true,
        });
        coalescer.plan(&batch);
        assert_eq!(coalescer.frames(), 3);
        assert_eq!(resegment(&frame_bytes(&coalescer, &batch, 0)).len(), 2);
    }

    #[test]
    fn coalesces_udp_and_v6_when_enabled() {
        let src = "fd00::9".parse::<Ipv6Addr>().unwrap();
        let dst = "fd00::1".parse::<Ipv6Addr>().unwrap();
        let datagrams: Vec<Vec<u8>> = [1200, 1200, 1200, 700, 1200]
            .iter()
            .map(|&n| ipv6(src, dst, proto::UDP, &udp(4433, 50000, &vec![9; n])))
            .collect();
        let mut batch: Vec<Vec<u8>> = Vec::new();
        for d in &datagrams {
            batch.push(d.clone());
        }

        let mut off = Coalescer::new(CoalesceConfig {
            tcp: true,
            udp: false,
        });
        off.plan(&batch);
        assert_eq!(off.frames(), 5);

        let mut on = Coalescer::new(CoalesceConfig {
            tcp: true,
            udp: true,
        });
        on.plan(&batch);
        assert_eq!(on.frames(), 2);
        let first = frame_bytes(&on, &batch, 0);
        assert_eq!(VirtioNetHdr::decode(&first).unwrap().gso, GsoKind::UdpL4);
        let back = resegment(&first);
        assert_eq!(back, datagrams[..4].to_vec());
        assert!(back.iter().all(|p| checksums_valid(p)));
    }

    #[test]
    fn caps_segments_per_frame() {
        let mut batch: Vec<Vec<u8>> = Vec::new();
        for i in 0..100u32 {
            batch.push(v4_tcp(1, i * 10, TCP_ACK, &[0; 10]));
        }
        let mut coalescer = Coalescer::new(CoalesceConfig {
            tcp: true,
            udp: false,
        });
        coalescer.plan(&batch);
        assert_eq!(coalescer.frames(), 2);
        assert_eq!(
            resegment(&frame_bytes(&coalescer, &batch, 0)).len(),
            MAX_SEGMENTS
        );
    }
}
