//! `inet` and `cidr`: a port of Postgres's `network.c`.

use super::net_in::{v4_cidr, v4_in, v6_in};
use crate::error::{ExecError, Result, SqlState};
use crate::types::{Datum, TypeKind};

/// An address and how many of its bits are the network's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Net {
    /// Whether it is of IPv6.
    pub v6: bool,
    /// The bits of the network.
    pub bits: u8,
    /// The address, from the highest bit; IPv4's takes 32.
    pub addr: u128,
}

/// The first `n` bits of 128.
#[inline]
fn first(n: u8) -> u128 {
    match n {
        0 => 0,
        n => u128::MAX << (128 - u32::from(n).min(128)),
    }
}

/// What [`Net::pack`] writes for an address of IPv4, with its host's bits.
#[inline]
fn v4_bytes(addr: u32, bits: u8) -> [u8; 10] {
    let mask = u32::MAX.checked_shl(32 - u32::from(bits.min(32)));
    let network = addr & mask.unwrap_or(0);
    let mut b = [2; 10];
    b[1..5].copy_from_slice(&network.to_be_bytes());
    b[5] = bits;
    b[6..].copy_from_slice(&(addr ^ network).to_be_bytes());
    b
}

impl Net {
    /// The address of IPv4.
    #[inline]
    fn first32(self) -> u32 {
        (self.addr >> 96) as u32
    }

    /// The most bytes [`Net::pack`] writes.
    pub(crate) const LONGEST: usize = 34;

    /// Orders as `network_cmp` does.
    #[inline]
    pub fn key(self) -> (bool, u128, u8, u128) {
        let network = self.addr & first(self.bits);
        (self.v6, network, self.bits, self.addr)
    }

    /// How many bits an address has.
    #[inline]
    pub fn width(self) -> u8 {
        if self.v6 { 128 } else { 32 }
    }

    /// The address's bytes.
    pub fn octets(&self) -> ([u8; 16], usize) {
        (self.addr.to_be_bytes(), usize::from(self.width() / 8))
    }

    /// Appends it so that bytes order as [`network_cmp`] does: the family,
    /// the network's bits, how many they are, and the rest if there is any.
    ///
    /// Networks compare by the bits both have first. The longer one's others
    /// are compared here with zeros, which never puts it before the shorter.
    ///
    /// [`network_cmp`]: https://github.com/postgres/postgres/blob/REL_17_STABLE/src/backend/utils/adt/network.c
    #[inline]
    pub fn pack(self, out: &mut Vec<u8>) {
        // The host's bits are written with the rest, which is a copy of a known size, and
        // taken back if there are none.
        let (n, host) = if self.v6 {
            let network = self.addr & first(self.bits);
            let host = self.addr ^ network;
            let mut b = [3; 34];
            b[1..17].copy_from_slice(&network.to_be_bytes());
            b[17] = self.bits;
            b[18..].copy_from_slice(&host.to_be_bytes());
            out.extend_from_slice(&b);
            (16, host != 0)
        } else {
            let b = v4_bytes(self.first32(), self.bits);
            out.extend_from_slice(&b);
            (4, b[6..] != [0; 4])
        };
        if !host {
            out.truncate(out.len() - n);
        }
    }

    /// What [`Net::pack`] wrote; `None` if it is nothing it writes.
    #[inline]
    pub fn unpack(b: &[u8]) -> Option<Net> {
        let (v6, n) = match b.first()? {
            2 => (false, 4),
            3 => (true, 16),
            _ => return None,
        };
        let word = |b: &[u8]| {
            let mut a = [0; 16];
            a[..n].copy_from_slice(b);
            u128::from_be_bytes(a)
        };
        let network = word(b.get(1..=n)?);
        let bits = *b.get(n + 1)?;
        let host = match &b[n + 2..] {
            [] => 0,
            h if h.len() == n => match word(h) {
                0 => return None,
                h => h,
            },
            _ => return None,
        };
        let net = Net {
            v6,
            bits,
            addr: network | host,
        };
        let split = first(bits);
        (bits <= net.width() && network & !split == 0 && host & split == 0).then_some(net)
    }

    /// The value of `kind` that stored bytes are; `None` if they are none.
    #[inline]
    pub fn checked(b: &[u8], kind: TypeKind) -> Option<Net> {
        Net::unpack(b).filter(|n| kind != TypeKind::Cidr || *n == n.network())
    }

    /// A value of a column, which was checked when it came there.
    #[inline]
    pub(crate) fn of(b: &[u8]) -> Net {
        if let [2, a, b, c, d, bits, host @ ..] = b {
            let host = <[u8; 4]>::try_from(host).map_or(0, u32::from_be_bytes);
            let addr = u32::from_be_bytes([*a, *b, *c, *d]) | host;
            return Net {
                v6: false,
                bits: *bits,
                addr: u128::from(addr) << 96,
            };
        }
        Net::unpack(b).unwrap_or(Net {
            v6: false,
            bits: 0,
            addr: 0,
        })
    }

    /// As a value of `kind`.
    pub fn datum(self, kind: TypeKind) -> Datum {
        let mut out = Vec::with_capacity(Net::LONGEST);
        self.pack(&mut out);
        Datum::Packed(kind, out.into())
    }

    /// Without the host's bits (`cidr_set_masklen_internal`).
    #[inline]
    pub fn network(self) -> Net {
        let addr = self.addr & first(self.bits);
        Net { addr, ..self }
    }

    /// The mask of a network this long.
    pub fn netmask(self) -> Net {
        let (addr, bits) = (first(self.bits), self.width());
        Net { addr, bits, ..self }
    }

    /// The bits that are not in the mask.
    pub fn hostmask(self) -> Net {
        let addr = first(self.bits) ^ first(self.width());
        let bits = self.width();
        Net { addr, bits, ..self }
    }

    /// The network's last address.
    pub fn broadcast(self) -> Net {
        let addr = self.addr | self.hostmask().addr;
        Net { addr, ..self }
    }

    /// Whether the first bits of both, as many as the shorter network has,
    /// are the same (`network_overlap`).
    #[inline]
    pub fn overlaps(self, other: Net) -> bool {
        let common = first(self.bits.min(other.bits));
        self.v6 == other.v6 && (self.addr ^ other.addr) & common == 0
    }

    /// With a network of `bits` bits, -1 for all.
    pub fn with_bits(self, bits: i32) -> Result<Net> {
        let all = self.width();
        let bits = match bits {
            -1 => all,
            n => u8::try_from(n).ok().filter(|n| *n <= all).ok_or_else(|| {
                let e = format!("invalid mask length: {n}");
                ExecError::new(SqlState::InvalidParameterValue, e)
            })?,
        };
        Ok(Net { bits, ..self })
    }

    /// The smallest network both are in (`inet_merge`).
    pub fn merge(self, other: Net) -> Result<Net> {
        if self.v6 != other.v6 {
            let e = "cannot merge addresses from different families";
            return Err(ExecError::new(SqlState::InvalidParameterValue, e));
        }
        let same = (self.addr ^ other.addr).leading_zeros() as u8;
        let bits = same.min(self.bits).min(other.bits);
        Ok(Net { bits, ..self }.network())
    }

    /// The bits of both by `f`, called `name` in the error of two families.
    pub fn zip(self, other: Net, name: &str, f: impl FnOnce(u128, u128) -> u128) -> Result<Net> {
        if self.v6 != other.v6 {
            let e = format!("cannot {name} inet values of different sizes");
            return Err(ExecError::new(SqlState::InvalidParameterValue, e));
        }
        Ok(Net {
            addr: f(self.addr, other.addr),
            bits: self.bits.max(other.bits),
            ..self
        })
    }

    /// Every bit the other way.
    pub fn inverted(self) -> Net {
        let addr = self.addr ^ first(self.width());
        Net { addr, ..self }
    }

    /// The address `n` further (`internal_inetpl`).
    pub fn plus(self, n: i64) -> Result<Net> {
        if !self.v6 {
            let sum = i64::from(self.first32()).checked_add(n);
            let sum = sum.and_then(|s| u32::try_from(s).ok());
            let addr = u128::from(sum.ok_or_else(out_of_range)?) << 96;
            return Ok(Net { addr, ..self });
        }
        let sum = self.addr.checked_add_signed(n.into());
        let addr = sum.ok_or_else(out_of_range)?;
        Ok(Net { addr, ..self })
    }

    /// How far it is from `other` (`inetmi`).
    pub fn distance(self, other: Net) -> Result<i64> {
        if self.v6 != other.v6 {
            let e = "cannot subtract inet values of different sizes";
            return Err(ExecError::new(SqlState::InvalidParameterValue, e));
        }
        // Of 128 bits, a distance that is too long for them wraps around.
        let unused = 128 - u32::from(self.width());
        let by = (self.addr >> unused).wrapping_sub(other.addr >> unused);
        i64::try_from(by as i128).map_err(|_| out_of_range())
    }

    /// Reads an `inet`, or a `cidr`.
    pub fn parse(s: &str, kind: TypeKind) -> Result<Net> {
        let cidr = kind == TypeKind::Cidr;
        let b = s.as_bytes();
        // One of IPv6 has a colon after at most four digits; no other may have any.
        let net = match (b.iter().take(5).any(|c| *c == b':'), cidr) {
            (true, _) => v6_in(b),
            (false, true) => v4_cidr(b),
            (false, false) => v4_in(b),
        };
        let net = net.ok_or_else(|| {
            let e = format!("invalid input syntax for type {}: \"{s}\"", kind.name());
            ExecError::new(SqlState::InvalidTextRepresentation, e)
        })?;
        if cidr && net != net.network() {
            let e = format!("invalid cidr value: \"{s}\"");
            let e = ExecError::new(SqlState::InvalidTextRepresentation, e);
            return Err(e.with_detail("Value has bits set to right of mask."));
        }
        Ok(net)
    }
}

#[cold]
fn out_of_range() -> ExecError {
    ExecError::new(SqlState::NumericValueOutOfRange, "result is out of range")
}
