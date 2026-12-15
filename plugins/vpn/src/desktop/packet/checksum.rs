//! Internet checksum (RFC 1071) and incremental updates (RFC 1624).

use std::net::IpAddr;

/// Running ones' complement sum. Words are big-endian; bytes may be added in
/// any number of calls as long as every call but the last has an even
/// length.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Checksum(u64);

impl Checksum {
    /// Adds `bytes` to the sum. An odd trailing byte is padded with zero.
    #[must_use]
    pub fn add_bytes(self, bytes: &[u8]) -> Self {
        let mut sum = self.0;
        let (words, mut rest) = bytes.as_chunks::<8>();
        for &word in words {
            // Ones' complement addition on 64-bit words: the end-around carry
            // keeps the sum congruent with the 16-bit one.
            let (next, carry) = sum.overflowing_add(u64::from_be_bytes(word));
            sum = next + u64::from(carry);
        }
        while let [high, low, tail @ ..] = rest {
            sum = add_carry(sum, u64::from(u16::from_be_bytes([*high, *low])));
            rest = tail;
        }
        if let [last] = rest {
            sum = add_carry(sum, u64::from(*last) << 8);
        }
        Self(sum)
    }

    /// Adds one 16-bit word.
    #[must_use]
    pub fn add_u16(self, word: u16) -> Self {
        Self(add_carry(self.0, u64::from(word)))
    }

    /// Adds one 32-bit value as two words.
    #[must_use]
    pub fn add_u32(self, value: u32) -> Self {
        Self(add_carry(self.0, u64::from(value)))
    }

    /// Adds the TCP/UDP pseudo-header of `src` → `dst` for `protocol` and an
    /// upper-layer length of `len` bytes. Both addresses must be of the same
    /// family.
    #[must_use]
    pub fn pseudo_header(self, src: IpAddr, dst: IpAddr, protocol: u8, len: u32) -> Self {
        let sum = match (src, dst) {
            (IpAddr::V4(src), IpAddr::V4(dst)) => {
                self.add_bytes(&src.octets()).add_bytes(&dst.octets())
            }
            (IpAddr::V6(src), IpAddr::V6(dst)) => {
                self.add_bytes(&src.octets()).add_bytes(&dst.octets())
            }
            (IpAddr::V4(_), IpAddr::V6(_)) | (IpAddr::V6(_), IpAddr::V4(_)) => self,
        };
        sum.add_u16(u16::from(protocol)).add_u32(len)
    }

    /// The sum folded to 16 bits, not complemented: what a partial checksum
    /// field holds for offloading (`VIRTIO_NET_HDR_F_NEEDS_CSUM`).
    #[must_use]
    pub const fn fold(self) -> u16 {
        let mut sum = self.0;
        while sum > 0xffff {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the loop leaves at most 16 significant bits"
        )]
        let folded = sum as u16;
        folded
    }

    /// The checksum to store in a header: the complemented fold.
    #[must_use]
    pub const fn finish(self) -> u16 {
        !self.fold()
    }
}

fn add_carry(sum: u64, value: u64) -> u64 {
    let (next, carry) = sum.overflowing_add(value);
    next + u64::from(carry)
}

/// Difference between two byte strings of equal, even length, to apply to
/// every checksum covering them ([`Adjustment::apply`]).
///
/// Computed once when
/// several checksums cover the same rewritten bytes (an IPv4 header and the
/// TCP pseudo-header both cover the addresses).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Adjustment(Checksum);

impl Adjustment {
    /// Adds the replacement of `old` by `new`. Both must have the same, even
    /// length.
    #[must_use]
    pub fn replace(self, old: &[u8], new: &[u8]) -> Self {
        debug_assert_eq!(old.len(), new.len());
        debug_assert_eq!(old.len() % 2, 0);
        let mut sum = self.0;
        for (&old, &new) in old.as_chunks::<2>().0.iter().zip(new.as_chunks::<2>().0) {
            sum = sum
                .add_u16(!u16::from_be_bytes(old))
                .add_u16(u16::from_be_bytes(new));
        }
        Self(sum)
    }

    /// `checksum` updated for the replacement (RFC 1624, eqn. 3:
    /// `HC' = ~(~HC + ~m + m')`).
    #[must_use]
    pub fn apply(self, checksum: u16) -> u16 {
        !self.0.add_u16(!checksum).fold()
    }

    /// Like [`Adjustment::apply`] for a UDP checksum: zero means "no
    /// checksum" over IPv4 and stays zero, and a computed zero is sent as
    /// `0xffff` (RFC 768).
    #[must_use]
    pub fn apply_udp(self, checksum: u16) -> u16 {
        if checksum == 0 {
            return 0;
        }
        match self.apply(checksum) {
            0 => 0xffff,
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 1071 section 3 example.
    #[test]
    fn rfc1071_example() {
        let bytes = [0x00, 0x01, 0xf2, 0x03, 0xf4, 0xf5, 0xf6, 0xf7];
        assert_eq!(Checksum::default().add_bytes(&bytes).fold(), 0xddf2);
    }

    #[test]
    fn split_adds_match_one_add() {
        let bytes: Vec<u8> = (0..=255u8).cycle().take(1001).collect();
        let whole = Checksum::default().add_bytes(&bytes).fold();
        let split = Checksum::default()
            .add_bytes(&bytes[..10])
            .add_bytes(&bytes[10..522])
            .add_bytes(&bytes[522..])
            .fold();
        assert_eq!(whole, split);
    }

    #[test]
    fn known_ipv4_header() {
        // Header from Wikipedia's IPv4 checksum example: 0xb861.
        let mut header = [
            0x45, 0x00, 0x00, 0x73, 0x00, 0x00, 0x40, 0x00, 0x40, 0x11, 0x00, 0x00, 0xc0, 0xa8,
            0x00, 0x01, 0xc0, 0xa8, 0x00, 0xc7,
        ];
        assert_eq!(Checksum::default().add_bytes(&header).finish(), 0xb861);
        header[10..12].copy_from_slice(&0xb861u16.to_be_bytes());
        assert_eq!(Checksum::default().add_bytes(&header).fold(), 0xffff);
    }

    #[test]
    fn incremental_update_matches_recompute() {
        let mut header = [
            0x45, 0x00, 0x00, 0x73, 0x00, 0x00, 0x40, 0x00, 0x40, 0x11, 0x00, 0x00, 0xc0, 0xa8,
            0x00, 0x01, 0xc0, 0xa8, 0x00, 0xc7,
        ];
        let before = Checksum::default().add_bytes(&header).finish();
        let new_src = [100, 64, 3, 9];
        let adjust = Adjustment::default().replace(&header[12..16], &new_src);
        header[12..16].copy_from_slice(&new_src);
        assert_eq!(
            adjust.apply(before),
            Checksum::default().add_bytes(&header).finish()
        );
    }
}
