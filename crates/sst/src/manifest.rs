//! `SstSet`: the part of a bucket manifest that lists its SSTs, the manifest-level drops and
//! the heat hints ([SST format](../../../docs/design/sst-format.md) §9, decision OQ-48).
//! `pscale-bucket` wraps it with the epoch, the conditional write and the manifest MAC.
//!
//! Every key bound is a [`Bound`]: ids in clear, the rest sealed under its database's range key,
//! sealed once when the range is made and carried through every encode. Decoding opens what the
//! keyring allows; a revoked database's bounds stay opaque.

use crate::bound::{Bound, MAX_ID, Role, db_of};
use crate::codec::{self, Codec, Cursor, put_bytes, put_varint};
use crate::crypt::Keyring;
use crate::entry::{KeyRange, MAX_KEY};
use crate::error::{Error, Result};
use crate::meta::{MAX_TOP_INDEX, SstMeta};
use crate::reader::successor;

mod edit;

/// The encoding version.
pub const SET_VERSION: u8 = 2;
/// The largest encoded set: the manifest's cap.
pub const MAX_SET_BYTES: usize = 2 * 1024 * 1024;
/// The most heat hints a set keeps.
pub const MAX_HEAT_HINTS: usize = 64;

/// A key range as the manifest stores it, and its opened form when the keyring allows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedRange {
    /// The first key.
    pub start: Bound,
    /// The first key after the range; none is unbounded.
    pub end: Option<Bound>,
    /// The opened range; none while a database's key is unavailable.
    pub plain: Option<KeyRange>,
}

fn roles(kind: u8) -> (Role, Role) {
    match kind {
        0 => (Role::ClipStart, Role::ClipEnd),
        1 => (Role::DropStart, Role::DropEnd),
        _ => (Role::HeatStart, Role::HeatEnd),
    }
}

const CLIP: u8 = 0;
const DROP: u8 = 1;
const HEAT: u8 = 2;

impl SealedRange {
    /// Every key: id-only bounds, nothing sealed.
    pub fn all() -> Self {
        SealedRange {
            start: Bound {
                id: Vec::new(),
                rest: None,
            },
            end: None,
            plain: Some(KeyRange::all()),
        }
    }

    fn seal(r: &KeyRange, kind: u8, keys: &dyn Keyring) -> Result<Self> {
        let (rs, re) = roles(kind);
        let long = |k: &[u8]| k.len() > MAX_ID;
        let key_granular = long(&r.start) || r.end.as_deref().is_some_and(long);
        if key_granular {
            let same = match &r.end {
                Some(e) => {
                    db_of(&r.start).is_some() && db_of(&r.start) == db_of(e) || {
                        // An end that is exactly the next database's first key closes this one.
                        db_of(&r.start)
                            .is_some_and(|d| successor(&d.to_be_bytes()).as_deref() == Some(e))
                    }
                }
                None => false,
            };
            if !same {
                return Err(Error::TooLarge(
                    "a key-granular range whose ends lie in two databases",
                ));
            }
        }
        Ok(SealedRange {
            start: Bound::seal(&r.start, rs, keys)?,
            end: r
                .end
                .as_deref()
                .map(|e| Bound::seal(e, re, keys))
                .transpose()?,
            plain: Some(r.clone()),
        })
    }

    fn open(&mut self, kind: u8, keys: &dyn Keyring) -> Result<()> {
        let (rs, re) = roles(kind);
        let opened = (|| -> Result<KeyRange> {
            Ok(KeyRange {
                start: self.start.open(rs, keys)?,
                end: self.end.as_ref().map(|e| e.open(re, keys)).transpose()?,
            })
        })();
        self.plain = match opened {
            Ok(r) => Some(r),
            Err(Error::Revoked(_)) => None,
            Err(e) => return Err(e),
        };
        Ok(())
    }

    /// The keys the clear ids allow, a superset of the range: what an opaque range may cover.
    pub fn by_ids(&self) -> KeyRange {
        KeyRange {
            start: self.start.id.clone(),
            end: self.end.as_ref().map(|e| {
                if e.rest.is_some() {
                    successor(&e.id).unwrap_or_default()
                } else {
                    e.id.clone()
                }
            }),
        }
    }

    /// The opened range, or the id-level superset when opaque.
    pub fn bounds(&self) -> KeyRange {
        self.plain.clone().unwrap_or_else(|| self.by_ids())
    }

    fn encode(&self, out: &mut Vec<u8>) {
        self.start.encode(out);
        match &self.end {
            Some(e) => {
                out.push(1);
                e.encode(out);
            }
            None => out.push(0),
        }
    }

    fn decode(c: &mut Cursor<'_>) -> Result<Self> {
        let start = Bound::decode(c)?;
        let end = match c.u8()? {
            0 => None,
            1 => Some(Bound::decode(c)?),
            _ => return Err(Error::Corrupt("key range flag")),
        };
        Ok(SealedRange {
            start,
            end,
            plain: None,
        })
    }
}

/// One SST of a bucket, or the part of one a revoked database pins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SstEntry {
    /// The SST's id (128 random bits, chosen by the folding leader; its object name).
    pub id: u128,
    /// 0 for L0; deeper levels hold non-overlapping SSTs.
    pub level: u8,
    /// Order within L0: higher is newer.
    pub seq: u64,
    /// Keys outside the clip are not this bucket's.
    pub clip: SealedRange,
    /// The SST's directory and large databases' extras.
    pub meta: SstMeta,
    /// Where it may hold data: per database its id range, or a large database's opened key
    /// range when it has no tombstones. Computed, never stored.
    pub spans: Vec<KeyRange>,
}

fn db_range(db: u64) -> KeyRange {
    let id = db.to_be_bytes();
    KeyRange {
        start: id.to_vec(),
        end: successor(&id),
    }
}

impl SstEntry {
    /// An entry for the SST `meta` describes (its id is `meta.sst_id`), sealing its clip and
    /// computing its spans with `keys`.
    pub fn new(
        level: u8,
        seq: u64,
        clip: &KeyRange,
        meta: SstMeta,
        keys: &dyn Keyring,
    ) -> Result<Self> {
        let clip = SealedRange::seal(clip, CLIP, keys)?;
        Self::with_sealed(meta.sst_id, level, seq, clip, meta, keys)
    }

    fn with_sealed(
        id: u128,
        level: u8,
        seq: u64,
        clip: SealedRange,
        meta: SstMeta,
        keys: &dyn Keyring,
    ) -> Result<Self> {
        if id != meta.sst_id {
            return Err(Error::Corrupt(
                "an SST entry naming another SST's directory",
            ));
        }
        let mut spans = Vec::with_capacity(meta.dbs.len());
        for r in &meta.dbs {
            let opened = match (&r.large, r.has_tombstones()) {
                (Some(l), false) => match (
                    l.start.open(Role::SstStart, keys),
                    l.end.open(Role::SstEnd, keys),
                ) {
                    (Ok(s), Ok(mut e)) => {
                        e.push(0);
                        Some(KeyRange {
                            start: s,
                            end: Some(e),
                        })
                    }
                    (Err(Error::Revoked(_)), _) | (_, Err(Error::Revoked(_))) => None,
                    (Err(e), _) | (_, Err(e)) => return Err(e),
                },
                _ => None,
            };
            spans.push(opened.unwrap_or_else(|| db_range(r.db_id)));
        }
        Ok(SstEntry {
            id,
            level,
            seq,
            clip,
            meta,
            spans,
        })
    }

    /// The smallest range holding everything the entry may hold: the hull of its spans, inside
    /// its clip. Empty when it holds no database.
    pub fn extent(&self) -> KeyRange {
        let mut spans = self.spans.iter();
        let Some(first) = spans.next() else {
            return KeyRange::new(&[], &[]);
        };
        let hull = spans.fold(first.clone(), |h, s| KeyRange {
            start: h.start.min(s.start.clone()),
            end: match (h.end, &s.end) {
                (Some(a), Some(b)) => Some(a.max(b.clone())),
                _ => None,
            },
        });
        hull.intersect(&self.clip.bounds())
    }

    /// The part of this entry that database `db_id` pins after its key is revoked: only its
    /// row, clipped to its id range. One SST may so appear under several disjoint clips.
    pub fn pin(&self, db_id: u64) -> Option<SstEntry> {
        let i = self.meta.dbs.iter().position(|r| r.db_id == db_id)?;
        let mut meta = self.meta.clone();
        meta.dbs = vec![meta.dbs[i].clone()];
        let r = db_range(db_id);
        Some(SstEntry {
            id: self.id,
            level: self.level,
            seq: self.seq,
            clip: SealedRange {
                start: Bound {
                    id: r.start.clone(),
                    rest: None,
                },
                end: r.end.clone().map(|e| Bound { id: e, rest: None }),
                plain: Some(r.clone()),
            },
            meta,
            spans: vec![self.spans[i].clone()],
        })
    }

    /// True when the SST may hold data (entries or range tombstones) for a key in `range`.
    pub fn touches(&self, range: &KeyRange) -> bool {
        let range = range.intersect(&self.clip.bounds());
        self.spans.iter().any(|s| range.meets(s))
    }
}

/// Groups ranges into as few chains as a greedy pass finds, each in key order with disjoint
/// ranges: one for a sorted run, more only where ranges overlap (a large database split across
/// SSTs whose span is its whole id range). Returns indices into `extents`.
pub fn chains(extents: &[KeyRange]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..extents.len()).collect();
    order.sort_by(|&a, &b| extents[a].start.cmp(&extents[b].start));
    let mut out: Vec<Vec<usize>> = Vec::new();
    for i in order {
        // The first chain whose last range ends at or before this one starts.
        let fits = out.iter_mut().find(|c| {
            let last = *c.last().expect("a chain is never empty");
            extents[last]
                .end
                .as_ref()
                .is_some_and(|end| *end <= extents[i].start)
        });
        match fits {
            Some(c) => c.push(i),
            None => out.push(vec![i]),
        }
    }
    out
}

/// A manifest-level drop: `DROP TABLE` or `DROP DATABASE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropRange {
    /// The keys dropped.
    pub range: SealedRange,
    /// Versions older than this are hidden.
    pub ts: u64,
}

/// A hot key range and its weight, for warming a new leader's cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeatHint {
    /// The keys.
    pub range: SealedRange,
    /// Relative heat.
    pub weight: u32,
}

/// The SSTs of a bucket, its manifest-level drops and its heat hints.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SstSet {
    /// The SSTs, in any order.
    pub ssts: Vec<SstEntry>,
    /// `DROP TABLE` and `DROP DATABASE`: hide versions older than `ts` in the range.
    pub drops: Vec<DropRange>,
    /// Hot ranges, at most [`MAX_HEAT_HINTS`].
    pub heat: Vec<HeatHint>,
}

impl SstSet {
    /// Adds a drop of `range` at `ts`, sealing its bounds.
    pub fn add_drop(&mut self, range: &KeyRange, ts: u64, keys: &dyn Keyring) -> Result<()> {
        self.drops.push(DropRange {
            range: SealedRange::seal(range, DROP, keys)?,
            ts,
        });
        Ok(())
    }

    /// Adds a heat hint, sealing its bounds.
    pub fn add_heat(&mut self, range: &KeyRange, weight: u32, keys: &dyn Keyring) -> Result<()> {
        self.heat.push(HeatHint {
            range: SealedRange::seal(range, HEAT, keys)?,
            weight,
        });
        Ok(())
    }

    /// True when a version of a key in `range` older than one `ssts[i]` holds may exist outside
    /// it: then a zone map may not skip its blocks, since the skip would expose that version.
    /// Age is by timestamp, not by level or seq, because commits fold out of timestamp order
    /// (OQ-54): another SST whose oldest version is older than `ssts[i]`'s newest may hold one,
    /// and so may the unfolded commits unless every commit up to `ssts[i]`'s newest is folded
    /// (`folded_through`, the fold's closed timestamp). `folded_through` must come from the
    /// same manifest view as `self`: every commit at or below it is in an SST of this set.
    pub fn has_older_overlap(&self, i: usize, range: &KeyRange, folded_through: u64) -> bool {
        let me = &self.ssts[i];
        if me.meta.max_ts > folded_through {
            return true;
        }
        let range = range.intersect(&me.clip.bounds());
        self.ssts
            .iter()
            .enumerate()
            .any(|(j, o)| j != i && o.meta.min_ts < me.meta.max_ts && o.touches(&range))
    }

    /// True when a manifest-level drop hides `key` at version `ts`. A drop whose bounds are
    /// opaque fails closed: it hides every key its ids allow.
    pub fn dropped(&self, key: &[u8], ts: u64) -> bool {
        self.drops
            .iter()
            .any(|d| ts < d.ts && d.range.bounds().contains(key))
    }

    /// True when a drop covers all of database `db_id` at or after `ts`: a fold omits its data
    /// without needing its key.
    pub fn drops_database(&self, db_id: u64) -> bool {
        let whole = db_range(db_id);
        self.drops.iter().any(|d| {
            let r = d.range.by_ids();
            r.start <= whole.start
                && match (&r.end, &whole.end) {
                    (None, _) => true,
                    (Some(e), Some(w)) => e >= w,
                    (Some(_), None) => false,
                }
                && d.range.start.rest.is_none()
                && d.range.end.as_ref().is_none_or(|e| e.rest.is_none())
        })
    }

    /// Encodes the set in the unsealed envelope, refusing one over the manifest's cap.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.heat.len() > MAX_HEAT_HINTS {
            return Err(Error::TooLarge("over 64 heat hints"));
        }
        let mut p = vec![SET_VERSION];
        put_varint(&mut p, self.ssts.len() as u64);
        let mut top = Vec::new();
        for s in &self.ssts {
            p.extend_from_slice(&s.id.to_le_bytes());
            p.push(s.level);
            p.extend_from_slice(&s.seq.to_le_bytes());
            s.clip.encode(&mut p);
            top.clear();
            s.meta.encode(&mut top);
            put_bytes(&mut p, &top);
            if p.len() > MAX_SET_BYTES {
                return Err(Error::TooLarge("SST set over 2 MiB"));
            }
        }
        put_varint(&mut p, self.drops.len() as u64);
        for d in &self.drops {
            d.range.encode(&mut p);
            p.extend_from_slice(&d.ts.to_le_bytes());
        }
        put_varint(&mut p, self.heat.len() as u64);
        for h in &self.heat {
            h.range.encode(&mut p);
            p.extend_from_slice(&h.weight.to_le_bytes());
        }
        let mut out = Vec::with_capacity(p.len() + codec::ENVELOPE_TRAILER);
        codec::seal(&mut out, &p, Codec::None, &mut codec::Scratch::default());
        if out.len() > MAX_SET_BYTES {
            return Err(Error::TooLarge("SST set over 2 MiB"));
        }
        Ok(out)
    }

    /// Checks and decodes a set, opening every bound the keyring allows.
    pub fn decode(env: &[u8], keys: &dyn Keyring) -> Result<Self> {
        if env.len() > MAX_SET_BYTES {
            return Err(Error::TooLarge("SST set over 2 MiB"));
        }
        let opened = codec::open(env, MAX_SET_BYTES)?;
        let mut c = Cursor::new(opened.bytes());
        if c.u8()? != SET_VERSION {
            return Err(Error::Corrupt("unknown SST set version"));
        }
        let n = c.len(MAX_SET_BYTES)?;
        let mut ssts = Vec::with_capacity(n.min(1024));
        for _ in 0..n {
            let id = u128::from_le_bytes(c.take(16)?.try_into().expect("16 bytes"));
            let level = c.u8()?;
            let seq = c.u64()?;
            let mut clip = SealedRange::decode(&mut c)?;
            clip.open(CLIP, keys)?;
            let meta = SstMeta::decode(c.bytes(MAX_TOP_INDEX)?)?;
            ssts.push(SstEntry::with_sealed(id, level, seq, clip, meta, keys)?);
        }
        let n = c.len(MAX_SET_BYTES)?;
        let mut drops = Vec::with_capacity(n.min(1024));
        for _ in 0..n {
            let mut range = SealedRange::decode(&mut c)?;
            range.open(DROP, keys)?;
            drops.push(DropRange {
                range,
                ts: c.u64()?,
            });
        }
        let n = c.len(MAX_HEAT_HINTS)?;
        let mut heat = Vec::with_capacity(n);
        for _ in 0..n {
            let mut range = SealedRange::decode(&mut c)?;
            range.open(HEAT, keys)?;
            heat.push(HeatHint {
                range,
                weight: c.u32()?,
            });
        }
        if !c.is_empty() {
            return Err(Error::Corrupt("SST set length"));
        }
        const { assert!(MAX_KEY >= MAX_ID) };
        Ok(SstSet { ssts, drops, heat })
    }
}
