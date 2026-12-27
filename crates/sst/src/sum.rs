//! Sums over entries ([SST format](../../../docs/design/sst-format.md) §7, decision OQ-121): what a
//! file holds, as one number that does not depend on the order it is taken in. What went into a merge
//! adds up to what came out of it and what it left out, or something was changed on the way.
//!
//! They find accidents. Nothing trusts one against an attacker, and since it could confirm a guess
//! of a row, a file holds it only in sealed sections.

use crate::entry::{EntryRef, RangeTombstone};
use crate::ribbon::key_hash;
use std::ops::{Add, AddAssign};
use xxhash_rust::xxh3::xxh3_64_with_seed;

/// Seeds and constants, part of the format: a value and the two ends of a tombstone hash apart from a key.
const VALUE: u64 = 0x7073_6361_6C65_2D76;
const START: u64 = 0x7073_6361_6C65_2D73;
const END: u64 = 0x7073_6361_6C65_2D65;
const A: u64 = 0x9E37_79B9_7F4A_7C15;
const B: u64 = 0xD1B5_4A32_D192_ED03;

/// Both halves of the product, folded: every bit of either factor reaches every bit.
#[inline]
fn fold(a: u64, b: u64) -> u64 {
    let p = u128::from(a) * u128::from(b);
    (p as u64) ^ (p >> 64) as u64
}

/// The hash of a value. One a little longer than 128 bytes, as many rows are, is hashed in two parts, the
/// second seeded with the first: XXH3 takes three times as long for 129 bytes as for 128.
#[inline]
fn value_hash(v: &[u8]) -> u64 {
    match v.split_at_checked(128) {
        Some((first, rest @ [_, ..])) if rest.len() <= 128 => {
            xxh3_64_with_seed(rest, xxh3_64_with_seed(first, VALUE))
        }
        _ => xxh3_64_with_seed(v, VALUE),
    }
}

/// The sum of some entries or some range tombstones: their hashes, added modulo 2^64.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sum(u64);

impl Sum {
    /// The sum of a tombstone alone.
    pub fn of_tombstone(t: &RangeTombstone) -> Sum {
        let ends = [(&t.start, START), (&t.end, END)];
        let [start, end] = ends.map(|(key, seed)| xxh3_64_with_seed(key, seed));
        Sum(fold(fold(start ^ A, end ^ B) ^ B, t.ts ^ A))
    }

    /// The sum of all of `list`.
    pub fn of_tombstones<'a>(list: impl IntoIterator<Item = &'a RangeTombstone>) -> Sum {
        let sums = list.into_iter().map(Sum::of_tombstone);
        sums.fold(Sum::default(), Add::add)
    }

    /// As a file stores it.
    pub fn to_u64(self) -> u64 {
        self.0
    }

    /// From what a file stores.
    pub fn from_u64(sum: u64) -> Sum {
        Sum(sum)
    }
}

impl Add for Sum {
    type Output = Sum;

    #[inline]
    fn add(self, other: Sum) -> Sum {
        Sum(self.0.wrapping_add(other.0))
    }
}

impl AddAssign for Sum {
    #[inline]
    fn add_assign(&mut self, other: Sum) {
        *self = *self + other;
    }
}

/// An entry's hashes: of its key, as filters hold it, and of all of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hashed {
    /// [`key_hash`] of its key.
    pub key: u64,
    /// The sum of the entry alone.
    pub sum: Sum,
}

impl Hashed {
    /// Hashes `e`.
    #[inline]
    pub fn of(e: &EntryRef<'_>) -> Hashed {
        Self::with(key_hash(e.key), e)
    }

    /// The same, if the hash of its key is known.
    #[inline]
    pub(crate) fn with(key: u64, e: &EntryRef<'_>) -> Hashed {
        let value = value_hash(e.value);
        let kind = u64::from(e.kind as u8);
        let sum = Sum(fold(fold(key ^ A, value ^ B) ^ B ^ kind, e.ts ^ A));
        Hashed { key, sum }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::Kind;
    use std::collections::BTreeSet;

    fn entry<'a>(key: &'a [u8], ts: u64, value: &'a [u8]) -> EntryRef<'a> {
        EntryRef {
            key,
            ts,
            kind: Kind::Put,
            value,
        }
    }

    /// The numbers are part of the format.
    #[test]
    fn sums_are_what_they_were() {
        let e = entry(b"database key", 77, b"a row");
        let t = RangeTombstone {
            start: b"a".to_vec(),
            end: b"b".to_vec(),
            ts: 9,
        };
        let long = [7; 200];
        let hashes = [e, entry(b"database key", 77, &long)].map(|e| Hashed::of(&e).sum);
        assert_eq!(
            hashes.map(Sum::to_u64),
            [5_454_772_396_661_326_691, 7_065_578_952_344_373_728]
        );
        let longer = [7; 300];
        let longer = Hashed::of(&entry(b"database key", 77, &longer)).sum;
        assert_eq!(longer.to_u64(), 6_910_816_306_624_480_438);
        assert_eq!(Sum::of_tombstone(&t).to_u64(), 15_956_987_131_387_312_690);
        assert_eq!(Hashed::of(&e).key, key_hash(e.key));
    }

    /// No single bit of an entry or a tombstone can change without its sum.
    #[test]
    fn every_bit_counts() {
        let (key, value) = (b"database key".to_vec(), b"a row".to_vec());
        let e = entry(&key, 77, &value);
        let mut seen = BTreeSet::from([Hashed::of(&e).sum.0]);
        let mut all = 1;
        let mut take = |e: EntryRef<'_>| {
            all += 1;
            seen.insert(Hashed::of(&e).sum.0);
        };
        let flips = |b: &[u8]| {
            let flip = |i: usize| {
                let mut c = b.to_vec();
                c[i / 8] ^= 1 << (i % 8);
                c
            };
            (0..b.len() * 8).map(flip).collect::<Vec<_>>()
        };
        flips(&key).iter().for_each(|k| take(entry(k, 77, &value)));
        flips(&value).iter().for_each(|v| take(entry(&key, 77, v)));
        (0..64).for_each(|b| take(entry(&key, 77 ^ (1 << b), &value)));
        // Bytes that move from the key to the value.
        take(entry(&key[..11], 77, b"ya row"));
        take(EntryRef {
            kind: Kind::Delete,
            ..e
        });
        assert_eq!(seen.len(), all);

        let t = |start: &[u8], end: &[u8], ts| RangeTombstone {
            start: start.to_vec(),
            end: end.to_vec(),
            ts,
        };
        let mut list = vec![t(b"ab", b"cd", 5), t(b"cd", b"ab", 5)];
        list.extend(flips(b"ab").iter().map(|s| t(s, b"cd", 5)));
        list.extend(flips(b"cd").iter().map(|e| t(b"ab", e, 5)));
        list.extend((0..64).map(|b| t(b"ab", b"cd", 5 ^ (1 << b))));
        let seen: BTreeSet<u64> = list.iter().map(|t| Sum::of_tombstone(t).0).collect();
        assert_eq!(seen.len(), list.len());
    }

    #[test]
    fn order_does_not_matter_and_number_does() {
        let [a, b] = [entry(b"a", 1, b""), entry(b"b", 2, b"x")].map(|e| Hashed::of(&e).sum);
        assert_eq!(a + b, b + a);
        assert_ne!(a + a, Sum::default(), "twice is not never");
        assert_ne!(a + b + b, a);
        let mut s = a;
        s += b;
        assert_eq!(s, Sum::from_u64((a + b).to_u64()));
    }
}
