//! `SstSet`: the part of a bucket manifest that lists its SSTs, the manifest-level drops and
//! the heat hints ([SST format](../../../docs/design/sst-format.md) §9). `pscale-bucket` wraps
//! it with the epoch and the conditional write.

use crate::codec::{self, Codec, Cursor, put_bytes, put_varint};
use crate::entry::{KeyRange, MAX_KEY, RangeTombstone};
use crate::error::{Error, Result};
use crate::meta::{MAX_TOP_INDEX, SstMeta};

/// The encoding version.
pub const SET_VERSION: u8 = 1;
/// The largest encoded set: the manifest's cap.
pub const MAX_SET_BYTES: usize = 2 * 1024 * 1024;
/// The most heat hints a set keeps.
pub const MAX_HEAT_HINTS: usize = 64;

/// One SST of a bucket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SstEntry {
    /// The SST's id (128 random bits, chosen by the folding leader; its object name).
    pub id: u128,
    /// 0 for L0; deeper levels hold non-overlapping SSTs.
    pub level: u8,
    /// Order within L0: higher is newer.
    pub seq: u64,
    /// Keys outside the clip are not this bucket's.
    pub clip: KeyRange,
    /// The SST's top index.
    pub meta: SstMeta,
}

impl SstEntry {
    /// True when this entry is older than `other`: lower `seq` in L0, or a deeper level.
    pub fn older_than(&self, other: &SstEntry) -> bool {
        match (self.level, other.level) {
            (0, 0) => self.seq < other.seq,
            (a, b) => a > b,
        }
    }

    /// True when the SST may hold data (entries or range tombstones) for a key in `range`.
    pub fn touches(&self, range: &KeyRange) -> bool {
        let range = range.intersect(&self.clip);
        let m = &self.meta;
        (m.has_entries() && range.meets_closed(&m.min_key, &m.max_key))
            || m.tombstones
                .iter()
                .any(|t| range.meets(&KeyRange::new(&t.start, &t.end)))
    }
}

/// A hot key range and its weight, for warming a new leader's cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeatHint {
    /// The keys.
    pub range: KeyRange,
    /// Relative heat.
    pub weight: u32,
}

/// The SSTs of a bucket, its manifest-level drops and its heat hints.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SstSet {
    /// The SSTs, in any order.
    pub ssts: Vec<SstEntry>,
    /// `DROP TABLE` and `DROP DATABASE`: hide versions older than `ts` in `[start, end)`.
    pub drops: Vec<RangeTombstone>,
    /// Hot ranges, at most [`MAX_HEAT_HINTS`].
    pub heat: Vec<HeatHint>,
}

fn put_range(out: &mut Vec<u8>, r: &KeyRange) {
    put_bytes(out, &r.start);
    match &r.end {
        Some(e) => {
            out.push(1);
            put_bytes(out, e);
        }
        None => out.push(0),
    }
}

fn get_range(c: &mut Cursor<'_>) -> Result<KeyRange> {
    let start = c.bytes(MAX_KEY)?.to_vec();
    let end = match c.u8()? {
        0 => None,
        1 => Some(c.bytes(MAX_KEY)?.to_vec()),
        _ => return Err(Error::Corrupt("key range flag")),
    };
    Ok(KeyRange { start, end })
}

impl SstSet {
    /// True when some SST older than `ssts[i]` could hold a version of a key in `range` that
    /// `ssts[i]` shadows: then a zone map may not skip its blocks.
    pub fn has_older_overlap(&self, i: usize, range: &KeyRange) -> bool {
        let me = &self.ssts[i];
        let range = range.intersect(&me.clip);
        self.ssts
            .iter()
            .enumerate()
            .any(|(j, o)| j != i && o.older_than(me) && o.touches(&range))
    }

    /// True when a manifest-level drop hides `key` at version `ts`.
    pub fn dropped(&self, key: &[u8], ts: u64) -> bool {
        self.drops.iter().any(|d| d.hides(key, ts))
    }

    /// Encodes and seals the set, refusing one over the manifest's cap.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.heat.len() > MAX_HEAT_HINTS {
            return Err(Error::TooLarge("over 64 heat hints"));
        }
        let ranges = self
            .ssts
            .iter()
            .map(|s| &s.clip)
            .chain(self.heat.iter().map(|h| &h.range));
        let long_range = ranges
            .into_iter()
            .any(|r| r.start.len() > MAX_KEY || r.end.as_ref().is_some_and(|e| e.len() > MAX_KEY));
        if long_range
            || self
                .drops
                .iter()
                .any(|d| d.start.len() > MAX_KEY || d.end.len() > MAX_KEY)
        {
            return Err(Error::TooLarge("a key over 8 KiB"));
        }
        let mut p = vec![SET_VERSION];
        put_varint(&mut p, self.ssts.len() as u64);
        let mut top = Vec::new();
        for s in &self.ssts {
            p.extend_from_slice(&s.id.to_le_bytes());
            p.push(s.level);
            p.extend_from_slice(&s.seq.to_le_bytes());
            put_range(&mut p, &s.clip);
            top.clear();
            s.meta.encode(&mut top);
            put_bytes(&mut p, &top);
            if p.len() > MAX_SET_BYTES {
                return Err(Error::TooLarge("SST set over 2 MiB"));
            }
        }
        put_varint(&mut p, self.drops.len() as u64);
        for d in &self.drops {
            put_bytes(&mut p, &d.start);
            put_bytes(&mut p, &d.end);
            p.extend_from_slice(&d.ts.to_le_bytes());
        }
        put_varint(&mut p, self.heat.len() as u64);
        for h in &self.heat {
            put_range(&mut p, &h.range);
            p.extend_from_slice(&h.weight.to_le_bytes());
        }
        let mut out = Vec::with_capacity(p.len() + codec::ENVELOPE_TRAILER);
        codec::seal(&mut out, &p, Codec::None, &mut Vec::new());
        if out.len() > MAX_SET_BYTES {
            return Err(Error::TooLarge("SST set over 2 MiB"));
        }
        Ok(out)
    }

    /// Checks and decodes a sealed set.
    pub fn decode(env: &[u8]) -> Result<Self> {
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
            let id = u128::from_le_bytes(c.take(16)?.try_into().map_err(|_| Error::Corrupt("id"))?);
            let level = c.u8()?;
            let seq = c.u64()?;
            let clip = get_range(&mut c)?;
            let meta = SstMeta::decode(c.bytes(MAX_TOP_INDEX)?)?;
            ssts.push(SstEntry {
                id,
                level,
                seq,
                clip,
                meta,
            });
        }
        let n = c.len(MAX_SET_BYTES)?;
        let mut drops = Vec::with_capacity(n.min(1024));
        for _ in 0..n {
            let start = c.bytes(MAX_KEY)?.to_vec();
            let end = c.bytes(MAX_KEY)?.to_vec();
            drops.push(RangeTombstone {
                start,
                end,
                ts: c.u64()?,
            });
        }
        let n = c.len(MAX_HEAT_HINTS)?;
        let mut heat = Vec::with_capacity(n);
        for _ in 0..n {
            let range = get_range(&mut c)?;
            heat.push(HeatHint {
                range,
                weight: c.u32()?,
            });
        }
        if !c.is_empty() {
            return Err(Error::Corrupt("SST set length"));
        }
        Ok(SstSet { ssts, drops, heat })
    }
}
