//! Which partition a row belongs to: a port of Postgres 17's `common/hashfn.c`, of the hash
//! functions of its types, and of `partitioning/partbounds.c`. Rows have to lie where Postgres
//! would put them, so that a dump of one partition loads into the same (OQ-102).

use crate::error::{ExecError, Result, SqlState};
use crate::scalar::mac;
use crate::scalar::net::Net;
use crate::types::{Datum, Interval, Numeric, TypeKind, bpchar_trim};

/// `HASH_PARTITION_SEED`.
const SEED: u64 = 0x7A5B_2236_7996_DCFD;

/// `mix` of Bob Jenkins's `lookup3`.
#[inline]
fn mix([mut a, mut b, mut c]: [u32; 3]) -> [u32; 3] {
    a = a.wrapping_sub(c) ^ c.rotate_left(4);
    c = c.wrapping_add(b);
    b = b.wrapping_sub(a) ^ a.rotate_left(6);
    a = a.wrapping_add(c);
    c = c.wrapping_sub(b) ^ b.rotate_left(8);
    b = b.wrapping_add(a);
    a = a.wrapping_sub(c) ^ c.rotate_left(16);
    c = c.wrapping_add(b);
    b = b.wrapping_sub(a) ^ a.rotate_left(19);
    a = a.wrapping_add(c);
    c = c.wrapping_sub(b) ^ b.rotate_left(4);
    b = b.wrapping_add(a);
    [a, b, c]
}

/// `final`, and the two words that an extended hash is made of.
#[inline]
fn last([mut a, mut b, mut c]: [u32; 3]) -> u64 {
    c = (c ^ b).wrapping_sub(b.rotate_left(14));
    a = (a ^ c).wrapping_sub(c.rotate_left(11));
    b = (b ^ a).wrapping_sub(a.rotate_left(25));
    c = (c ^ b).wrapping_sub(b.rotate_left(16));
    a = (a ^ c).wrapping_sub(c.rotate_left(4));
    b = (b ^ a).wrapping_sub(a.rotate_left(14));
    c = (c ^ b).wrapping_sub(b.rotate_left(24));
    u64::from(b) << 32 | u64::from(c)
}

/// The state for a key of `len` bytes and a seed that is not 0.
#[inline]
fn begin(len: usize, seed: u64) -> [u32; 3] {
    let start = 0x9e37_79b9_u32
        .wrapping_add(len as u32)
        .wrapping_add(3_923_095);
    let (high, low) = ((seed >> 32) as u32, seed as u32);
    mix([start.wrapping_add(high), start.wrapping_add(low), start])
}

/// `hash_bytes_extended`.
#[inline]
fn bytes(key: &[u8], seed: u64) -> u64 {
    let mut s = begin(key.len(), seed);
    let (blocks, rest) = key.as_chunks::<12>();
    let word =
        |b: &[u8; 12], at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    let add = |s: &mut [u32; 3], b: &[u8; 12]| {
        for (i, s) in s.iter_mut().enumerate() {
            *s = s.wrapping_add(word(b, 4 * i));
        }
    };
    for b in blocks {
        add(&mut s, b);
        s = mix(s);
    }
    // The last word's lowest byte is left to the length.
    let mut b = [0; 12];
    let (whole, more) = rest.split_at(rest.len().min(8));
    b[..whole.len()].copy_from_slice(whole);
    b[9..9 + more.len()].copy_from_slice(more);
    add(&mut s, &b);
    last(s)
}

/// `hash_uint32_extended`.
#[inline]
fn word(k: u32, seed: u64) -> u64 {
    let [a, b, c] = begin(4, seed);
    last([a.wrapping_add(k), b, c])
}

/// `hashint8extended`: a value that fits a smaller integer has that one's hash.
#[inline]
fn long(v: i64, seed: u64) -> u64 {
    let high = (v >> 32) as u32;
    word(v as u32 ^ if v >= 0 { high } else { !high }, seed)
}

/// `hashfloat8extended`.
#[inline]
fn float(v: f64, seed: u64) -> u64 {
    if v == 0.0 {
        return seed;
    }
    let v = if v.is_nan() { f64::NAN.abs() } else { v };
    bytes(&v.to_le_bytes(), seed)
}

/// `hash_numeric_extended`: of the digits to base 10,000 without the zeros around them.
fn numeric(n: Numeric, seed: u64) -> u64 {
    if n.is_special() {
        return seed;
    }
    if n.mantissa == 0 {
        return seed.wrapping_sub(1);
    }
    // From the last digit to the first, then the other way round.
    let mut digits = [0u8; 2 * 11];
    let (mut at, mut count) = (digits.len(), 0);
    let mut push = |digit: u128| {
        if digit != 0 || at < digits.len() {
            at -= 2;
            digits[at..at + 2].copy_from_slice(&(digit as u16).to_le_bytes());
        }
        count += 1;
    };
    let mut left = n.mantissa.unsigned_abs();
    let odd = u32::from(n.scale % 4);
    if odd > 0 {
        let part = 10u128.pow(odd);
        push(left % part * 10u128.pow(4 - odd));
        left /= part;
    }
    while left > 0 {
        push(left % 10_000);
        left /= 10_000;
    }
    let mut zeros = 0;
    while digits[at + zeros..at + zeros + 2] == [0, 0] {
        zeros += 2;
    }
    let weight = count - zeros as i64 / 2 - 1 - i64::from(n.scale.div_ceil(4));
    bytes(&digits[at + zeros..], seed) ^ weight as u64
}

/// `hashinetextended`: of the family, the bits and the address as Postgres stores them.
fn net(n: Net, seed: u64) -> u64 {
    let (octets, len) = n.octets();
    let mut b = [0; 18];
    b[0] = if n.v6 { 3 } else { 2 };
    b[1] = n.bits;
    b[2..2 + len].copy_from_slice(&octets[..len]);
    bytes(&b[..2 + len], seed)
}

/// The hash of one value that is not null by its type's default operator class.
#[inline]
fn value(d: &Datum, seed: u64) -> Option<u64> {
    Some(match d {
        Datum::Int4(v) | Datum::Date(v) => word(*v as u32, seed),
        Datum::Int8(v) | Datum::Time(v) | Datum::Timestamp(v) | Datum::TimestampTz(v) => {
            long(*v, seed)
        }
        Datum::Text(s) => bytes(s.as_bytes(), seed),
        Datum::Uuid(b) => bytes(b, seed),
        Datum::Int2(v) => word(i32::from(*v) as u32, seed),
        Datum::Bool(v) => word(u32::from(*v), seed),
        Datum::Oid(v) => word(*v, seed),
        Datum::Float4(v) => float(f64::from(*v), seed),
        Datum::Float8(v) => float(*v, seed),
        Datum::Numeric(v) => numeric(*v, seed),
        Datum::Bpchar(s) => bytes(bpchar_trim(s.as_bytes()), seed),
        Datum::Bytea(b) => bytes(b, seed),
        Datum::TimeTz(v) => long(v.micros, seed) ^ word(v.zone as u32, seed),
        Datum::Interval(v) => long(Interval::span(*v) as i64, seed),
        Datum::Word(TypeKind::Char, v) => word(i32::from(*v as i8) as u32, seed),
        Datum::Word(TypeKind::Macaddr, v) => bytes(&v.to_be_bytes()[2..], seed),
        Datum::Word(TypeKind::Macaddr8, v) => bytes(&mac::of_wide_key(*v).to_be_bytes(), seed),
        Datum::Word(k, v) if is_number(*k) => word(*v as u32, seed),
        Datum::Packed(TypeKind::Inet | TypeKind::Cidr, b) => net(Net::of(b), seed),
        _ => return None,
    })
}

fn is_number(kind: TypeKind) -> bool {
    kind.is_reg() || matches!(kind, TypeKind::Oid | TypeKind::Xid | TypeKind::Cid)
}

/// Whether tables may be divided by a column of this kind. Postgres also has hashes for arrays, `jsonb`,
/// `oidvector`, `aclitem` and records.
pub fn divides(kind: TypeKind) -> bool {
    use TypeKind as K;
    is_number(kind)
        || matches!(
            kind,
            K::Bool | K::Char | K::Int2 | K::Int4 | K::Int8 | K::Float4 | K::Float8 | K::Numeric
        )
        || matches!(
            kind,
            K::Text | K::Varchar | K::Bpchar | K::Name | K::Bytea | K::Uuid
        )
        || matches!(
            kind,
            K::Date | K::Time | K::TimeTz | K::Timestamp | K::TimestampTz | K::Interval
        )
        || matches!(kind, K::Inet | K::Cidr | K::Macaddr | K::Macaddr8)
}

/// `hash_combine64`.
#[inline]
fn combine(row: u64, one: u64) -> u64 {
    let one = one.wrapping_add(0x49a0_f4dd_15e5_a8e3);
    row ^ one.wrapping_add(row << 54).wrapping_add(row >> 7)
}

/// The hash of a row that has `d` as the next value of its partition key after those of `row`.
#[inline]
pub(crate) fn with(row: u64, d: &Datum) -> Result<u64> {
    if d.is_null() {
        return Ok(row);
    }
    Ok(combine(row, value(d, SEED).ok_or_else(|| unhashed(d))?))
}

/// The same for a text or a `bytea`; a `char(n)` is without its trailing blanks.
#[inline]
pub(crate) fn with_bytes(row: u64, d: &[u8]) -> u64 {
    combine(row, bytes(d, SEED))
}

/// `compute_partition_hash_value`: the hash of a row by its values of the partition key, whose kinds
/// [`divides`] admits.
#[inline]
pub fn hash<'d>(key: impl IntoIterator<Item = &'d Datum>) -> Result<u64> {
    key.into_iter().try_fold(0, with)
}

#[cold]
fn unhashed(d: &Datum) -> ExecError {
    let name = d.kind().map_or("null", TypeKind::name);
    let message = format!("no partition for a value of type {name}");
    ExecError::new(SqlState::InternalError, message)
}

/// A partition's share: the rows whose hash leaves `remainder` when divided by `modulus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Share {
    /// How many partitions like this one would make the whole table; never 0.
    pub modulus: u32,
    /// Less than that.
    pub remainder: u32,
}

impl Share {
    /// Whether a row with this hash is in it.
    #[inline]
    pub fn has(self, hash: u64) -> bool {
        hash % u64::from(self.modulus) == u64::from(self.remainder)
    }

    /// Whether a row may be in both.
    pub fn overlaps(self, other: Share) -> bool {
        let less = self.modulus.min(other.modulus);
        // One modulus is a factor of the other.
        self.remainder % less == other.remainder % less
    }
}

/// The largest modulus for which every remainder has a place in memory. Beyond it the partitions are
/// asked one by one.
const PLACES: u32 = 1 << 14;

/// Finds the partition of a hash.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shares {
    all: Box<[Share]>,
    /// By the remainder of the largest modulus: which of them, or [`NOBODY`].
    places: Box<[u32]>,
}

const NOBODY: u32 = u32::MAX;

impl Shares {
    /// Of partitions that do not overlap, each modulus a factor of the next larger one.
    pub fn new(all: Vec<Share>) -> Shares {
        let most = all.iter().map(|s| s.modulus).max().unwrap_or(0);
        let mut places = vec![NOBODY; if most <= PLACES { most as usize } else { 0 }];
        if !places.is_empty() {
            for (i, s) in all.iter().enumerate() {
                let own = places.iter_mut().skip(s.remainder as usize);
                own.step_by(s.modulus as usize).for_each(|p| *p = i as u32);
            }
        }
        Shares {
            all: all.into(),
            places: places.into(),
        }
    }

    /// The partitions, in the order in which they were given.
    pub fn all(&self) -> &[Share] {
        &self.all
    }

    /// Which partition has the rows with this hash, if any.
    #[inline]
    pub fn find(&self, hash: u64) -> Option<usize> {
        if self.places.is_empty() {
            return self.all.iter().position(|s| s.has(hash));
        }
        let i = self.places[(hash % self.places.len() as u64) as usize];
        (i != NOBODY).then_some(i as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share(modulus: u32, remainder: u32) -> Share {
        Share { modulus, remainder }
    }

    #[test]
    fn a_hash_has_the_one_partition_that_says_so() {
        let mixed = vec![share(2, 1), share(4, 0), share(8, 2)];
        let wide = PLACES * 2;
        let many = vec![share(2, 1), share(wide, 6), share(wide, 0)];
        for all in [mixed, many, vec![share(1, 0)], vec![]] {
            let found = Shares::new(all.clone());
            assert_eq!(found.all(), all);
            for h in (0..100).chain([u64::MAX - 1, u64::MAX, u64::from(wide) * 3 + 6]) {
                let slow = all
                    .iter()
                    .position(|s| h % u64::from(s.modulus) == u64::from(s.remainder));
                assert_eq!(found.find(h), slow, "{h} among {all:?}");
            }
        }
    }

    #[test]
    fn shares_overlap_if_a_row_can_be_in_both() {
        let all = [1, 2, 4, 8].map(|m| (0..m).map(move |r| share(m, r)));
        let all: Vec<Share> = all.into_iter().flatten().collect();
        for a in &all {
            for b in &all {
                let both = (0..8).any(|h| a.has(h) && b.has(h));
                assert_eq!(a.overlaps(*b), both, "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn a_kind_without_a_hash_is_told_of() {
        assert!(!divides(TypeKind::Jsonb));
        let e = hash([&Datum::Word(TypeKind::Money, 1)]).unwrap_err();
        assert_eq!(e.message, "no partition for a value of type money");
        assert_eq!(hash([&Datum::Null, &Datum::Null]), Ok(0));
    }
}
