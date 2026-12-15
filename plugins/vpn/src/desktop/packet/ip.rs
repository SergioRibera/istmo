//! Read-only views of IPv4/IPv6 packets: addresses, transport protocol and
//! ports, as far as segmentation, coalescing and filtering need them.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// IP protocol numbers used here.
pub mod proto {
    /// ICMP for IPv4.
    pub const ICMP: u8 = 1;
    /// TCP.
    pub const TCP: u8 = 6;
    /// UDP.
    pub const UDP: u8 = 17;
    /// ICMP for IPv6.
    pub const ICMPV6: u8 = 58;
    /// IPv6 hop-by-hop options.
    pub const HOP_BY_HOP: u8 = 0;
    /// IPv6 routing header.
    pub const ROUTING: u8 = 43;
    /// IPv6 fragment header.
    pub const FRAGMENT: u8 = 44;
    /// IPv6 destination options.
    pub const DEST_OPTS: u8 = 60;
}

/// IPv4 header without options.
pub const IPV4_HEADER: usize = 20;
/// Fixed IPv6 header.
pub const IPV6_HEADER: usize = 40;
/// Extension headers followed before giving up on finding the transport.
const MAX_EXTENSIONS: usize = 4;

/// Why a packet could not be parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// Shorter than its headers claim.
    Truncated,
    /// Neither IPv4 nor IPv6, or a malformed header.
    Malformed,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Truncated => "packet truncated",
            Self::Malformed => "malformed IP header",
        })
    }
}

impl std::error::Error for ParseError {}

/// Where the transport header is, if this packet has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fragment {
    /// Not fragmented, or the first fragment: the transport header follows.
    First,
    /// A later fragment: no transport header.
    Later,
}

/// Parsed IP header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpHeader {
    /// Source address.
    pub src: IpAddr,
    /// Destination address.
    pub dst: IpAddr,
    /// Transport protocol (after IPv6 extension headers).
    pub protocol: u8,
    /// Offset of the transport header.
    pub l4_offset: usize,
    /// Length the IP header claims for the whole packet; never more than the
    /// buffer.
    pub total_len: usize,
    /// Fragment position.
    pub fragment: Fragment,
}

impl IpHeader {
    /// Parses the IP header of `packet`.
    ///
    /// # Errors
    ///
    /// [`ParseError`] when the header is malformed or truncated.
    pub fn parse(packet: &[u8]) -> Result<Self, ParseError> {
        match packet.first().map(|b| b >> 4) {
            Some(4) => Self::parse_v4(packet),
            Some(6) => Self::parse_v6(packet),
            _ => Err(ParseError::Malformed),
        }
    }

    fn parse_v4(packet: &[u8]) -> Result<Self, ParseError> {
        let header: &[u8; IPV4_HEADER] = packet
            .get(..IPV4_HEADER)
            .and_then(|h| h.try_into().ok())
            .ok_or(ParseError::Truncated)?;
        let ihl = usize::from(header[0] & 0x0f) * 4;
        let total_len = usize::from(u16::from_be_bytes([header[2], header[3]]));
        if ihl < IPV4_HEADER || total_len < ihl {
            return Err(ParseError::Malformed);
        }
        if total_len > packet.len() {
            return Err(ParseError::Truncated);
        }
        let offset = u16::from_be_bytes([header[6], header[7]]) & 0x1fff;
        Ok(Self {
            src: IpAddr::V4(Ipv4Addr::new(
                header[12], header[13], header[14], header[15],
            )),
            dst: IpAddr::V4(Ipv4Addr::new(
                header[16], header[17], header[18], header[19],
            )),
            protocol: header[9],
            l4_offset: ihl,
            total_len,
            fragment: if offset == 0 {
                Fragment::First
            } else {
                Fragment::Later
            },
        })
    }

    fn parse_v6(packet: &[u8]) -> Result<Self, ParseError> {
        let header: &[u8; IPV6_HEADER] = packet
            .get(..IPV6_HEADER)
            .and_then(|h| h.try_into().ok())
            .ok_or(ParseError::Truncated)?;
        let total_len = IPV6_HEADER + usize::from(u16::from_be_bytes([header[4], header[5]]));
        if total_len > packet.len() {
            return Err(ParseError::Truncated);
        }
        let mut src = [0u8; 16];
        src.copy_from_slice(&header[8..24]);
        let mut dst = [0u8; 16];
        dst.copy_from_slice(&header[24..40]);

        let mut protocol = header[6];
        let mut offset = IPV6_HEADER;
        let mut fragment = Fragment::First;
        for _ in 0..MAX_EXTENSIONS {
            match protocol {
                proto::HOP_BY_HOP | proto::ROUTING | proto::DEST_OPTS => {
                    let ext = packet
                        .get(offset..offset + 2)
                        .ok_or(ParseError::Truncated)?;
                    protocol = ext[0];
                    offset += (usize::from(ext[1]) + 1) * 8;
                }
                proto::FRAGMENT => {
                    let ext = packet
                        .get(offset..offset + 8)
                        .ok_or(ParseError::Truncated)?;
                    protocol = ext[0];
                    if u16::from_be_bytes([ext[2], ext[3]]) >> 3 != 0 {
                        fragment = Fragment::Later;
                    }
                    offset += 8;
                }
                _ => break,
            }
        }
        if offset > total_len {
            return Err(ParseError::Truncated);
        }
        Ok(Self {
            src: IpAddr::V6(Ipv6Addr::from(src)),
            dst: IpAddr::V6(Ipv6Addr::from(dst)),
            protocol,
            l4_offset: offset,
            total_len,
            fragment,
        })
    }

    /// Whether this is an IPv6 packet.
    #[must_use]
    pub const fn is_v6(&self) -> bool {
        matches!(self.src, IpAddr::V6(_))
    }

    /// Transport header and payload, up to the length the IP header claims.
    #[must_use]
    pub fn l4<'a>(&self, packet: &'a [u8]) -> &'a [u8] {
        packet.get(self.l4_offset..self.total_len).unwrap_or(&[])
    }

    /// Ports and ICMP fields of the transport header.
    #[must_use]
    pub fn ports(&self, packet: &[u8]) -> Ports {
        if self.fragment == Fragment::Later {
            return Ports::None;
        }
        let l4 = self.l4(packet);
        match (self.protocol, l4) {
            (proto::TCP | proto::UDP, [s0, s1, d0, d1, ..]) => Ports::Ports {
                src: u16::from_be_bytes([*s0, *s1]),
                dst: u16::from_be_bytes([*d0, *d1]),
            },
            (proto::ICMP | proto::ICMPV6, [kind, _, _, _, id0, id1, ..]) => Ports::Icmp {
                kind: *kind,
                id: u16::from_be_bytes([*id0, *id1]),
            },
            _ => Ports::None,
        }
    }
}

/// Transport fields used for connection tracking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ports {
    /// TCP or UDP ports.
    Ports {
        /// Source port.
        src: u16,
        /// Destination port.
        dst: u16,
    },
    /// ICMP type and the identifier field (echo messages).
    Icmp {
        /// ICMP type.
        kind: u8,
        /// Bytes 4..6 of the message: the echo identifier.
        id: u16,
    },
    /// No transport header, or a protocol without ports.
    None,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::desktop::packet::checksum::Checksum;

    /// IPv4 packet `src` → `dst` carrying `l4` as `protocol`, with a valid
    /// header checksum, DF set and the transport checksum computed when the
    /// protocol has one.
    pub(crate) fn ipv4(src: Ipv4Addr, dst: Ipv4Addr, protocol: u8, l4: &[u8]) -> Vec<u8> {
        let total = u16::try_from(IPV4_HEADER + l4.len()).unwrap();
        let mut packet = vec![0u8; IPV4_HEADER];
        packet[0] = 0x45;
        packet[2..4].copy_from_slice(&total.to_be_bytes());
        packet[4..6].copy_from_slice(&0x1234u16.to_be_bytes());
        packet[6] = 0x40;
        packet[8] = 64;
        packet[9] = protocol;
        packet[12..16].copy_from_slice(&src.octets());
        packet[16..20].copy_from_slice(&dst.octets());
        let csum = Checksum::default().add_bytes(&packet).finish();
        packet[10..12].copy_from_slice(&csum.to_be_bytes());
        packet.extend_from_slice(l4);
        fill_l4_checksum(&mut packet);
        packet
    }

    /// IPv6 packet `src` → `dst` carrying `l4` as `protocol`.
    pub(crate) fn ipv6(src: Ipv6Addr, dst: Ipv6Addr, protocol: u8, l4: &[u8]) -> Vec<u8> {
        let payload = u16::try_from(l4.len()).unwrap();
        let mut packet = vec![0u8; IPV6_HEADER];
        packet[0] = 0x60;
        packet[4..6].copy_from_slice(&payload.to_be_bytes());
        packet[6] = protocol;
        packet[7] = 64;
        packet[8..24].copy_from_slice(&src.octets());
        packet[24..40].copy_from_slice(&dst.octets());
        packet.extend_from_slice(l4);
        fill_l4_checksum(&mut packet);
        packet
    }

    /// TCP header (20 bytes, no options) plus payload; checksum left zero.
    pub(crate) fn tcp(src: u16, dst: u16, seq: u32, flags: u8, payload: &[u8]) -> Vec<u8> {
        let mut segment = vec![0u8; 20];
        segment[0..2].copy_from_slice(&src.to_be_bytes());
        segment[2..4].copy_from_slice(&dst.to_be_bytes());
        segment[4..8].copy_from_slice(&seq.to_be_bytes());
        segment[8..12].copy_from_slice(&7u32.to_be_bytes());
        segment[12] = 5 << 4;
        segment[13] = flags;
        segment[14..16].copy_from_slice(&512u16.to_be_bytes());
        segment.extend_from_slice(payload);
        segment
    }

    /// UDP header plus payload; checksum left zero.
    pub(crate) fn udp(src: u16, dst: u16, payload: &[u8]) -> Vec<u8> {
        let len = u16::try_from(8 + payload.len()).unwrap();
        let mut datagram = vec![0u8; 8];
        datagram[0..2].copy_from_slice(&src.to_be_bytes());
        datagram[2..4].copy_from_slice(&dst.to_be_bytes());
        datagram[4..6].copy_from_slice(&len.to_be_bytes());
        datagram.extend_from_slice(payload);
        datagram
    }

    /// Computes the TCP / UDP / ICMP checksum of a packet in place.
    pub(crate) fn fill_l4_checksum(packet: &mut [u8]) {
        let header = IpHeader::parse(packet).unwrap();
        let start = header.l4_offset;
        let len = header.total_len - start;
        let field = match header.protocol {
            proto::TCP => 16,
            proto::UDP => 6,
            proto::ICMP | proto::ICMPV6 => 2,
            _ => return,
        };
        if len < field + 2 {
            return;
        }
        packet[start + field..start + field + 2].fill(0);
        let mut sum = Checksum::default();
        if header.protocol != proto::ICMP {
            sum = sum.pseudo_header(
                header.src,
                header.dst,
                header.protocol,
                u32::try_from(len).unwrap(),
            );
        }
        let mut csum = sum.add_bytes(&packet[start..header.total_len]).finish();
        if header.protocol == proto::UDP && csum == 0 {
            csum = 0xffff;
        }
        packet[start + field..start + field + 2].copy_from_slice(&csum.to_be_bytes());
    }

    /// Whether every checksum of the packet verifies.
    pub(crate) fn checksums_valid(packet: &[u8]) -> bool {
        let header = IpHeader::parse(packet).unwrap();
        if !header.is_v6()
            && Checksum::default()
                .add_bytes(&packet[..header.l4_offset])
                .fold()
                != 0xffff
        {
            return false;
        }
        let l4 = header.l4(packet);
        let sum = if header.protocol == proto::ICMP {
            Checksum::default()
        } else {
            Checksum::default().pseudo_header(
                header.src,
                header.dst,
                header.protocol,
                u32::try_from(l4.len()).unwrap(),
            )
        };
        sum.add_bytes(l4).fold() == 0xffff
    }

    #[test]
    fn parses_v4_tcp() {
        let packet = ipv4(
            Ipv4Addr::new(100, 64, 0, 1),
            Ipv4Addr::new(100, 64, 0, 2),
            proto::TCP,
            &tcp(40000, 22, 1, 0x02, b""),
        );
        let header = IpHeader::parse(&packet).unwrap();
        assert_eq!(header.protocol, proto::TCP);
        assert_eq!(
            header.ports(&packet),
            Ports::Ports {
                src: 40000,
                dst: 22
            }
        );
        assert!(checksums_valid(&packet));
    }

    #[test]
    fn walks_v6_extension_headers() {
        let mut l4 = vec![proto::UDP, 0, 0, 0, 0, 0, 0, 0];
        l4.extend_from_slice(&udp(1, 53, b"q"));
        let mut packet = ipv6(
            Ipv6Addr::LOCALHOST,
            Ipv6Addr::LOCALHOST,
            proto::DEST_OPTS,
            &l4,
        );
        let header = IpHeader::parse(&packet).unwrap();
        assert_eq!(header.protocol, proto::UDP);
        assert_eq!(header.l4_offset, IPV6_HEADER + 8);
        assert_eq!(header.ports(&packet), Ports::Ports { src: 1, dst: 53 });

        packet.truncate(IPV6_HEADER + 4);
        assert_eq!(IpHeader::parse(&packet), Err(ParseError::Truncated));
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(IpHeader::parse(&[]), Err(ParseError::Malformed));
        assert_eq!(IpHeader::parse(&[0x45; 10]), Err(ParseError::Truncated));
        let mut short_total = ipv4(
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::LOCALHOST,
            proto::UDP,
            &udp(1, 2, b""),
        );
        short_total[2..4].copy_from_slice(&10u16.to_be_bytes());
        assert_eq!(IpHeader::parse(&short_total), Err(ParseError::Malformed));
    }
}
