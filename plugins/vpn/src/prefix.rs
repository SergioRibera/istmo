//! IP prefixes: interface addresses and route destinations.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

/// An address with a prefix length: an interface address
/// (`100.64.0.7/32`) or a route destination (`100.64.0.0/10`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IpPrefix {
    addr: IpAddr,
    len: u8,
}

impl IpPrefix {
    /// `addr/len`.
    ///
    /// # Errors
    ///
    /// [`PrefixError::TooLong`] when `len` exceeds 32 (IPv4) or 128 (IPv6).
    pub const fn new(addr: IpAddr, len: u8) -> Result<Self, PrefixError> {
        let max = match addr {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        if len > max {
            return Err(PrefixError::TooLong { addr, len });
        }
        Ok(Self { addr, len })
    }

    /// `0.0.0.0/0` or `::/0`.
    #[cfg(target_os = "linux")]
    pub(crate) const fn default_route(ipv6: bool) -> Self {
        let addr = if ipv6 {
            IpAddr::V6(Ipv6Addr::UNSPECIFIED)
        } else {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        };
        Self { addr, len: 0 }
    }

    /// `addr/32` or `addr/128`.
    #[must_use]
    pub const fn host(addr: IpAddr) -> Self {
        let len = match addr {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        Self { addr, len }
    }

    /// The address as given.
    #[must_use]
    pub const fn addr(&self) -> IpAddr {
        self.addr
    }

    /// Prefix length.
    #[must_use]
    pub const fn prefix_len(&self) -> u8 {
        self.len
    }

    /// Whether the prefix covers every address of its family (`/0`).
    #[must_use]
    pub const fn is_default(&self) -> bool {
        self.len == 0
    }

    /// Whether this is an IPv6 prefix.
    #[must_use]
    pub const fn is_ipv6(&self) -> bool {
        self.addr.is_ipv6()
    }

    /// The address with the host bits cleared (`100.64.0.7/10` →
    /// `100.64.0.0`).
    #[must_use]
    pub fn network(&self) -> IpAddr {
        match self.addr {
            IpAddr::V4(v4) => {
                let mask = u32::MAX.checked_shl(32 - u32::from(self.len)).unwrap_or(0);
                IpAddr::V4(Ipv4Addr::from(u32::from(v4) & mask))
            }
            IpAddr::V6(v6) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.len))
                    .unwrap_or(0);
                IpAddr::V6(Ipv6Addr::from(u128::from(v6) & mask))
            }
        }
    }

    /// Whether `addr` is in the prefix; never across families.
    #[must_use]
    pub fn contains(&self, addr: IpAddr) -> bool {
        self.is_ipv6() == addr.is_ipv6()
            && Self {
                addr,
                len: self.len,
            }
            .network()
                == self.network()
    }

    /// Whether every address of `other` is in the prefix.
    #[must_use]
    pub fn covers(&self, other: &Self) -> bool {
        self.len <= other.len && self.contains(other.addr)
    }

    /// The prefix with the host bits cleared.
    #[must_use]
    pub fn truncated(&self) -> Self {
        Self {
            addr: self.network(),
            len: self.len,
        }
    }

    /// The netmask of an IPv4 prefix or the prefix mask of an IPv6 one, as
    /// an address of the same family.
    #[must_use]
    pub fn mask(&self) -> IpAddr {
        match self.addr {
            IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::from(
                u32::MAX.checked_shl(32 - u32::from(self.len)).unwrap_or(0),
            )),
            IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::from(
                u128::MAX
                    .checked_shl(128 - u32::from(self.len))
                    .unwrap_or(0),
            )),
        }
    }
}

impl From<IpAddr> for IpPrefix {
    fn from(addr: IpAddr) -> Self {
        Self::host(addr)
    }
}

impl FromStr for IpPrefix {
    type Err = PrefixError;

    /// `"10.0.0.0/8"`, `"fd7a::1/128"`; a bare address is a host prefix.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = || PrefixError::Invalid(s.to_owned());
        let (addr, len) = match s.split_once('/') {
            Some((addr, len)) => (addr, Some(len)),
            None => (s, None),
        };
        let addr: IpAddr = addr.parse().map_err(|_| invalid())?;
        match len {
            Some(len) => Self::new(addr, len.parse().map_err(|_| invalid())?),
            None => Ok(Self::host(addr)),
        }
    }
}

impl fmt::Display for IpPrefix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.addr, self.len)
    }
}

/// Why an [`IpPrefix`] could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrefixError {
    /// Not `address[/length]`.
    Invalid(String),
    /// The length exceeds the family's bits.
    TooLong {
        /// The address.
        addr: IpAddr,
        /// The length asked for.
        len: u8,
    },
}

impl fmt::Display for PrefixError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(text) => write!(f, "invalid prefix {text:?}"),
            Self::TooLong { addr, len } => write!(f, "prefix length {len} too long for {addr}"),
        }
    }
}

impl std::error::Error for PrefixError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_parse_mask_and_truncate() {
        let p: IpPrefix = "100.64.3.9/10".parse().unwrap();
        assert_eq!(p.network(), "100.64.0.0".parse::<IpAddr>().unwrap());
        assert_eq!(p.mask(), "255.192.0.0".parse::<IpAddr>().unwrap());
        assert_eq!(p.truncated().to_string(), "100.64.0.0/10");
        let v6: IpPrefix = "fd7a:115c:a1e0::7".parse().unwrap();
        assert_eq!(v6.prefix_len(), 128);
        assert_eq!(v6.network(), v6.addr());
        let all: IpPrefix = "::/0".parse().unwrap();
        assert!(all.is_default());
        assert_eq!(all.mask(), "::".parse::<IpAddr>().unwrap());
        assert!(p.contains("100.127.0.1".parse().unwrap()));
        assert!(!p.contains("100.128.0.1".parse().unwrap()));
        assert!(!all.contains("10.0.0.1".parse().unwrap()));
        assert!(p.covers(&"100.64.8.0/24".parse().unwrap()));
        assert!(!p.covers(&"100.0.0.0/8".parse().unwrap()));
        assert!(matches!(
            "10.0.0.0/33".parse::<IpPrefix>(),
            Err(PrefixError::TooLong { len: 33, .. })
        ));
        assert!(matches!(
            "nope/3".parse::<IpPrefix>(),
            Err(PrefixError::Invalid(_))
        ));
    }
}
