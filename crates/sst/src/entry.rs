//! Entries and their order: user key ascending, then commit timestamp descending
//! ([SST format](../../../docs/design/sst-format.md) §1).

use crate::error::{Error, Result};
use crate::heads::first_word;
use std::cmp::Ordering;

/// The largest user key, in bytes.
pub const MAX_KEY: usize = 8 * 1024;
/// The largest value, in bytes.
pub const MAX_VALUE: usize = 1024 * 1024;

/// What an entry records. The discriminant is the byte stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// A row version.
    Put = 1,
    /// A point tombstone: the key has no row at this timestamp.
    Delete = 2,
}

impl Kind {
    /// Decodes the stored byte.
    pub fn from_byte(b: u8) -> Result<Self> {
        match b {
            1 => Ok(Kind::Put),
            2 => Ok(Kind::Delete),
            _ => Err(Error::Corrupt("unknown entry kind")),
        }
    }
}

/// One entry, borrowed from wherever it lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryRef<'a> {
    /// The user key.
    pub key: &'a [u8],
    /// The commit timestamp as `pscale-clock`'s order-preserving u64.
    pub ts: u64,
    /// Put or Delete.
    pub kind: Kind,
    /// The row bytes; empty for a Delete.
    pub value: &'a [u8],
}

/// Orders `(key, ts)` pairs as entries are stored: key ascending, then ts descending.
#[inline]
pub fn cmp_entry(a_key: &[u8], a_ts: u64, b_key: &[u8], b_ts: u64) -> Ordering {
    cmp_key(a_key, b_key).then(b_ts.cmp(&a_ts))
}

/// Byte order of two keys, as `[u8]::cmp`, eight bytes at a time and inline: a key starts with an
/// 8-byte database id and is short, so neither a merge nor a point read calls `memcmp` for it.
#[inline]
pub fn cmp_key(a: &[u8], b: &[u8]) -> Ordering {
    let len = a.len().min(b.len());
    let (x, y) = (&a[..len], &b[..len]);
    let (Some(x_end), Some(y_end)) = (x.last_chunk::<8>(), y.last_chunk::<8>()) else {
        return first_word(x)
            .cmp(&first_word(y))
            .then(a.len().cmp(&b.len()));
    };
    for (x, y) in x.as_chunks::<8>().0.iter().zip(y.as_chunks::<8>().0) {
        if x != y {
            return u64::from_be_bytes(*x).cmp(&u64::from_be_bytes(*y));
        }
    }
    // The last eight bytes again, with those not looked at yet: any that were are equal.
    let ends = u64::from_be_bytes(*x_end).cmp(&u64::from_be_bytes(*y_end));
    ends.then(a.len().cmp(&b.len()))
}

/// Checks an entry against the format's bounds.
pub fn check(e: &EntryRef<'_>) -> Result<()> {
    if e.key.len() > MAX_KEY {
        return Err(Error::TooLarge("key over 8 KiB"));
    }
    if e.value.len() > MAX_VALUE {
        return Err(Error::TooLarge("value over 1 MiB"));
    }
    if e.kind == Kind::Delete && !e.value.is_empty() {
        return Err(Error::Corrupt("a delete carries a value"));
    }
    Ok(())
}

/// A range tombstone: hides every version with a smaller timestamp of every key in
/// `[start, end)` (§5).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RangeTombstone {
    /// First key covered.
    pub start: Vec<u8>,
    /// First key not covered.
    pub end: Vec<u8>,
    /// The timestamp of the delete.
    pub ts: u64,
}

impl RangeTombstone {
    /// True when this tombstone hides `key` at version `ts`.
    pub fn hides(&self, key: &[u8], ts: u64) -> bool {
        ts < self.ts && self.covers(key)
    }

    /// True when `key` is inside `[start, end)`.
    pub fn covers(&self, key: &[u8]) -> bool {
        self.start.as_slice() <= key && key < self.end.as_slice()
    }
}

/// A key range `[start, end)`; `end: None` is unbounded.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct KeyRange {
    /// First key in the range.
    pub start: Vec<u8>,
    /// First key after the range, or none.
    pub end: Option<Vec<u8>>,
}

impl KeyRange {
    /// Every key.
    pub fn all() -> Self {
        KeyRange::default()
    }

    /// `[start, end)`.
    pub fn new(start: &[u8], end: &[u8]) -> Self {
        KeyRange {
            start: start.to_vec(),
            end: Some(end.to_vec()),
        }
    }

    /// True when `key` is in the range.
    #[inline]
    pub fn contains(&self, key: &[u8]) -> bool {
        cmp_key(&self.start, key).is_le()
            && self.end.as_deref().is_none_or(|e| cmp_key(key, e).is_lt())
    }

    /// True when some key is in both this range and `[lo, hi]` (both inclusive).
    pub fn meets_closed(&self, lo: &[u8], hi: &[u8]) -> bool {
        lo <= hi
            && !self.is_empty()
            && self.start.as_slice() <= hi
            && self.end.as_deref().is_none_or(|e| lo < e)
    }

    /// True when some key is in both ranges.
    pub fn meets(&self, other: &KeyRange) -> bool {
        let below = |r: &KeyRange, s: &[u8]| r.end.as_deref().is_none_or(|e| s < e);
        below(self, &other.start)
            && below(other, &self.start)
            && !self.is_empty()
            && !other.is_empty()
    }

    /// True when the range holds no key.
    pub fn is_empty(&self) -> bool {
        self.end
            .as_deref()
            .is_some_and(|e| e <= self.start.as_slice())
    }

    /// The keys in both ranges.
    pub fn intersect(&self, other: &KeyRange) -> KeyRange {
        let start = self.start.clone().max(other.start.clone());
        let end = match (&self.end, &other.end) {
            (Some(a), Some(b)) => Some(a.clone().min(b.clone())),
            (a, b) => a.clone().or_else(|| b.clone()),
        };
        KeyRange { start, end }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// The word-at-a-time order is byte order, shared prefixes and every length included.
        #[test]
        fn cmp_key_is_byte_order(
            prefix in proptest::collection::vec(0u8..3, 0..20),
            a in proptest::collection::vec(0u8..3, 0..12),
            b in proptest::collection::vec(0u8..3, 0..12),
        ) {
            let (a, b) = ([prefix.clone(), a].concat(), [prefix, b].concat());
            prop_assert_eq!(cmp_key(&a, &b), a.cmp(&b));
            prop_assert_eq!(cmp_key(&b, &a), b.cmp(&a));
            prop_assert_eq!(cmp_key(&a, &a), Ordering::Equal);
        }
    }

    #[test]
    fn newer_versions_sort_first_within_a_key() {
        assert_eq!(cmp_entry(b"a", 5, b"a", 3), Ordering::Less);
        assert_eq!(cmp_entry(b"a", 1, b"b", 9), Ordering::Less);
        assert_eq!(cmp_entry(b"a", 3, b"a", 3), Ordering::Equal);
    }

    #[test]
    fn tombstones_hide_strictly_older_versions_in_range() {
        let t = RangeTombstone {
            start: b"b".to_vec(),
            end: b"d".to_vec(),
            ts: 10,
        };
        assert!(t.hides(b"b", 9));
        assert!(
            !t.hides(b"b", 10),
            "a put in the deleting transaction survives"
        );
        assert!(!t.hides(b"d", 1));
        assert!(!t.hides(b"a", 1));
    }

    #[test]
    fn key_ranges_contain_meet_and_intersect() {
        let r = KeyRange::new(b"b", b"d");
        assert!(r.contains(b"b") && r.contains(b"c") && !r.contains(b"d") && !r.contains(b"a"));
        assert!(KeyRange::all().contains(b"") && KeyRange::all().contains(&[0xFF; 9]));
        assert!(
            r.meets_closed(b"a", b"b") && r.meets_closed(b"c", b"z") && !r.meets_closed(b"d", b"z")
        );
        assert!(!r.meets_closed(b"a", b"a0") && !r.meets_closed(b"c", b"b"));
        assert!(
            !KeyRange::new(b"c", b"c").meets_closed(b"a", b"z"),
            "an empty range meets nothing"
        );
        assert!(r.meets(&KeyRange::new(b"c", b"e")) && !r.meets(&KeyRange::new(b"d", b"e")));
        assert!(!r.meets(&KeyRange::new(b"c", b"c")) && r.meets(&KeyRange::all()));
        assert_eq!(
            r.intersect(&KeyRange::new(b"c", b"z")),
            KeyRange::new(b"c", b"d")
        );
        assert_eq!(KeyRange::all().intersect(&r), r);
        assert!(r.intersect(&KeyRange::new(b"x", b"z")).is_empty());
    }

    #[test]
    fn bounds_and_kinds_are_checked() {
        let big = vec![0u8; MAX_KEY + 1];
        let e = EntryRef {
            key: &big,
            ts: 1,
            kind: Kind::Put,
            value: b"",
        };
        assert!(check(&e).is_err());
        let v = vec![0u8; MAX_VALUE + 1];
        assert!(
            check(&EntryRef {
                key: b"k",
                ts: 1,
                kind: Kind::Put,
                value: &v
            })
            .is_err()
        );
        assert!(
            check(&EntryRef {
                key: b"k",
                ts: 1,
                kind: Kind::Delete,
                value: b"x"
            })
            .is_err()
        );
        assert!(
            check(&EntryRef {
                key: b"k",
                ts: 1,
                kind: Kind::Delete,
                value: b""
            })
            .is_ok()
        );
        assert!(Kind::from_byte(3).is_err());
        assert_eq!(Kind::from_byte(2).unwrap(), Kind::Delete);
    }
}
