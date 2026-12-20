//! Zone maps: per block and per chosen column, the null count, the value count and min/max
//! bounds truncated to 16 bytes ([SST format](../../../docs/design/sst-format.md) §4).
//!
//! Values are the SQL layer's memcomparable bytes, so bytewise order is the column's order and
//! this crate needs no types.

use crate::codec::Cursor;
use crate::error::{Error, Result};
use std::ops::Bound;

/// Bytes of a bound kept in a zone map.
pub const ZONE_PREFIX: usize = 16;
/// Columns one SST may zone-map.
pub const MAX_ZONE_COLUMNS: usize = 32;

/// Extracts the chosen columns of a row, as memcomparable bytes.
pub trait ZoneExtractor {
    /// The column ids mapped, in order; at most [`MAX_ZONE_COLUMNS`].
    fn columns(&self) -> &[u16];
    /// Writes column `index` (into `columns()`) of `value` into `out`, which arrives empty;
    /// returns false when the column is null.
    fn extract(&self, value: &[u8], index: usize, out: &mut Vec<u8>) -> bool;
}

/// Maps no column.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoZones;

impl ZoneExtractor for NoZones {
    fn columns(&self) -> &[u16] {
        &[]
    }
    fn extract(&self, _: &[u8], _: usize, _: &mut Vec<u8>) -> bool {
        false
    }
}

/// One column's zone over one block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zone {
    /// The column id.
    pub col: u16,
    /// Put entries whose column is null.
    pub nulls: u32,
    /// Put entries whose column is not null.
    pub values: u32,
    /// A lower bound of every value: the smallest, truncated to 16 bytes.
    pub min: Vec<u8>,
    /// The largest value truncated to 16 bytes; an upper bound unless `max_truncated`.
    pub max: Vec<u8>,
    /// When set, every value is at most some string that starts with `max`.
    pub max_truncated: bool,
}

impl Zone {
    /// An empty zone for `col`.
    pub fn new(col: u16) -> Self {
        Zone {
            col,
            nulls: 0,
            values: 0,
            min: Vec::new(),
            max: Vec::new(),
            max_truncated: false,
        }
    }

    /// Adds one value (`None` for null).
    pub fn observe(&mut self, v: Option<&[u8]>) {
        let Some(v) = v else {
            self.nulls += 1;
            return;
        };
        let t = &v[..v.len().min(ZONE_PREFIX)];
        let long = v.len() > ZONE_PREFIX;
        if self.values == 0 {
            self.min.extend_from_slice(t);
            self.max.extend_from_slice(t);
            self.max_truncated = long;
        } else {
            if t < self.min.as_slice() {
                self.min.clear();
                self.min.extend_from_slice(t);
            }
            match t.cmp(self.max.as_slice()) {
                std::cmp::Ordering::Greater => {
                    self.max.clear();
                    self.max.extend_from_slice(t);
                    self.max_truncated = long;
                }
                std::cmp::Ordering::Equal => self.max_truncated |= long,
                std::cmp::Ordering::Less => {}
            }
        }
        self.values += 1;
    }

    /// False only when no Put entry of the block can satisfy `pred`.
    pub fn may_match(&self, pred: &ZonePred) -> bool {
        match &pred.test {
            ZoneTest::IsNull => self.nulls > 0,
            ZoneTest::Range(lo, hi) => self.values > 0 && self.below(hi) && self.above(lo),
        }
    }

    /// Some value may be under the upper bound `hi`.
    fn below(&self, hi: &Bound<Vec<u8>>) -> bool {
        match hi {
            Bound::Unbounded => true,
            Bound::Included(h) => self.min.as_slice() <= h.as_slice(),
            Bound::Excluded(h) => self.min.as_slice() < h.as_slice(),
        }
    }

    /// Some value may be over the lower bound `lo`.
    fn above(&self, lo: &Bound<Vec<u8>>) -> bool {
        let (l, inclusive) = match lo {
            Bound::Unbounded => return true,
            Bound::Included(l) => (l.as_slice(), true),
            Bound::Excluded(l) => (l.as_slice(), false),
        };
        if self.max_truncated {
            // Values reach at most some string starting with `max`: every such string is below
            // `l` only when `l`'s own 16-byte prefix sorts after `max`.
            return l[..l.len().min(ZONE_PREFIX)] <= *self.max.as_slice();
        }
        if inclusive {
            self.max.as_slice() >= l
        } else {
            self.max.as_slice() > l
        }
    }

    /// Appends the encoding `col ‖ nulls ‖ values ‖ min ‖ max ‖ max_truncated`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.col.to_le_bytes());
        out.extend_from_slice(&self.nulls.to_le_bytes());
        out.extend_from_slice(&self.values.to_le_bytes());
        out.push(self.min.len() as u8);
        out.extend_from_slice(&self.min);
        out.push(self.max.len() as u8);
        out.extend_from_slice(&self.max);
        out.push(u8::from(self.max_truncated));
    }

    /// Decodes one zone.
    pub fn decode(c: &mut Cursor<'_>) -> Result<Self> {
        let col = c.u16()?;
        let nulls = c.u32()?;
        let values = c.u32()?;
        let n = usize::from(c.u8()?);
        let min = c.take(n.min(ZONE_PREFIX + 1))?.to_vec();
        let n = usize::from(c.u8()?);
        let max = c.take(n.min(ZONE_PREFIX + 1))?.to_vec();
        if min.len() > ZONE_PREFIX || max.len() > ZONE_PREFIX {
            return Err(Error::Corrupt("zone bound over 16 bytes"));
        }
        let max_truncated = match c.u8()? {
            0 => false,
            1 => true,
            _ => return Err(Error::Corrupt("zone flag")),
        };
        Ok(Zone {
            col,
            nulls,
            values,
            min,
            max,
            max_truncated,
        })
    }
}

/// A predicate on one column that a zone can rule out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZonePred {
    /// The column id.
    pub col: u16,
    /// What the column must satisfy.
    pub test: ZoneTest,
}

/// The tests a zone map can answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ZoneTest {
    /// Not null and within the bounds (memcomparable bytes).
    Range(Bound<Vec<u8>>, Bound<Vec<u8>>),
    /// Null.
    IsNull,
}

impl ZonePred {
    /// True when `v` (a column value, `None` for null) satisfies the predicate exactly.
    pub fn matches(&self, v: Option<&[u8]>) -> bool {
        match (&self.test, v) {
            (ZoneTest::IsNull, v) => v.is_none(),
            (ZoneTest::Range(..), None) => false,
            (ZoneTest::Range(lo, hi), Some(v)) => {
                let lo_ok = match lo {
                    Bound::Unbounded => true,
                    Bound::Included(l) => v >= l.as_slice(),
                    Bound::Excluded(l) => v > l.as_slice(),
                };
                let hi_ok = match hi {
                    Bound::Unbounded => true,
                    Bound::Included(h) => v <= h.as_slice(),
                    Bound::Excluded(h) => v < h.as_slice(),
                };
                lo_ok && hi_ok
            }
        }
    }
}

/// False only when some predicate is ruled out by its column's zone. A predicate on a column
/// the SST does not map rules nothing out.
pub fn may_match(zones: &[Zone], preds: &[ZonePred]) -> bool {
    preds.iter().all(|p| {
        zones
            .iter()
            .find(|z| z.col == p.col)
            .is_none_or(|z| z.may_match(p))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn zone_of(vals: &[Option<Vec<u8>>]) -> Zone {
        let mut z = Zone::new(3);
        for v in vals {
            z.observe(v.as_deref());
        }
        z
    }

    fn bound() -> impl Strategy<Value = Bound<Vec<u8>>> {
        prop_oneof![
            Just(Bound::Unbounded),
            proptest::collection::vec(0u8..4, 0..20).prop_map(Bound::Included),
            proptest::collection::vec(0u8..4, 0..20).prop_map(Bound::Excluded),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            rng_seed: proptest::test_runner::RngSeed::Fixed(0x2017),
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// The zone never rules out a block that holds a matching value: truncation keeps the
        /// bounds sound. Small alphabets make long shared prefixes common.
        #[test]
        fn zones_never_rule_out_a_match(
            vals in proptest::collection::vec(proptest::option::weighted(0.9, proptest::collection::vec(0u8..4, 0..24)), 1..12),
            lo in bound(), hi in bound(), null in any::<bool>()
        ) {
            let z = zone_of(&vals);
            let pred = ZonePred { col: 3, test: if null { ZoneTest::IsNull } else { ZoneTest::Range(lo, hi) } };
            let any = vals.iter().any(|v| pred.matches(v.as_deref()));
            prop_assert!(!any || z.may_match(&pred), "zone {:?} pred {:?}", z, pred);
            let mut enc = Vec::new();
            z.encode(&mut enc);
            let mut c = Cursor::new(&enc);
            prop_assert_eq!(Zone::decode(&mut c).unwrap(), z);
            prop_assert!(c.is_empty());
        }
    }

    #[test]
    fn zones_do_rule_out_disjoint_ranges() {
        let z = zone_of(&[Some(b"m".to_vec()), Some(b"p".to_vec()), None]);
        let r = |lo, hi| ZonePred {
            col: 3,
            test: ZoneTest::Range(lo, hi),
        };
        assert!(!z.may_match(&r(Bound::Excluded(b"p".to_vec()), Bound::Unbounded)));
        assert!(!z.may_match(&r(Bound::Unbounded, Bound::Excluded(b"m".to_vec()))));
        assert!(!z.may_match(&r(Bound::Included(b"q".to_vec()), Bound::Unbounded)));
        assert!(z.may_match(&r(Bound::Included(b"p".to_vec()), Bound::Unbounded)));
        assert!(z.may_match(&ZonePred {
            col: 3,
            test: ZoneTest::IsNull
        }));
        assert!(!zone_of(&[Some(b"a".to_vec())]).may_match(&ZonePred {
            col: 3,
            test: ZoneTest::IsNull
        }));
        assert!(!zone_of(&[None]).may_match(&r(Bound::Unbounded, Bound::Unbounded)));
        // A truncated max still rules out a bound whose prefix sorts after it.
        let long = zone_of(&[Some(vec![b'a'; 30])]);
        assert!(long.max_truncated);
        assert!(!long.may_match(&r(Bound::Included(b"b".to_vec()), Bound::Unbounded)));
        assert!(long.may_match(&r(Bound::Included(vec![b'a'; 40]), Bound::Unbounded)));
        // A column the SST does not map rules nothing out.
        assert!(may_match(
            std::slice::from_ref(&z),
            &[ZonePred {
                col: 9,
                test: ZoneTest::IsNull
            }]
        ));
        assert!(!may_match(
            &[z],
            &[r(Bound::Included(b"z".to_vec()), Bound::Unbounded)]
        ));
        let none = NoZones;
        assert!(none.columns().is_empty());
        assert!(!none.extract(b"", 0, &mut Vec::new()));
    }

    #[test]
    fn corrupt_zones_are_refused() {
        let mut enc = Vec::new();
        zone_of(&[Some(b"x".to_vec())]).encode(&mut enc);
        let flag = enc.len() - 1;
        enc[flag] = 2;
        assert!(Zone::decode(&mut Cursor::new(&enc)).is_err());
        let mut long = Vec::new();
        long.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 17]);
        long.extend_from_slice(&[0; 17]);
        long.extend_from_slice(&[0, 0]);
        assert!(Zone::decode(&mut Cursor::new(&long)).is_err());
    }
}
