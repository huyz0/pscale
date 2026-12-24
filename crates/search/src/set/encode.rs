//! An [`IndexSet`] as bytes.
//!
//! ```text
//! set     := "PSIX" ‖ format: u8 ‖ bucket ‖ position ‖ log ‖ shift ‖ builds: varints
//!            ‖ packs: n ‖ (bucket: varint ‖ id: 16 bytes)*, ascending
//!            ‖ indexes: n ‖ index*, ascending ‖ mac: 32 bytes
//! index   := db ‖ id ‖ build ‖ built_from ‖ horizon ‖ reached: varints ‖ about: n ‖ n bytes ‖ flags: u8
//!            ‖ start? ‖ end?: bounds ‖ segments ‖ built, of one that is being built: segments
//! segments := n ‖ segment*
//! segment := pack: its number above ‖ key_version ‖ offset ‖ len ‖ table ‖ paged ‖ heap: varints
//! ```

use std::collections::BTreeSet;

use pscale_crypto::MacKey;
use pscale_sst::bound::Bound;
use pscale_sst::codec::{Cursor, put_varint};
use pscale_sst::{Error, Result};

use super::{Index, IndexSet, MAX_SEGMENTS, Segment, State};
use crate::pack::{PackRef, Placed, Region};

const MAGIC: &[u8; 4] = b"PSIX";
const FORMAT: u8 = 5;
const MAC: usize = 32;
/// The most bytes a set encodes to: a part of a manifest that every reader takes whole.
pub const MAX_BYTES: usize = 8 << 20;

const STATE: u8 = 0b11;
const BEHIND: u8 = 1 << 2;
const START: u8 = 1 << 3;
const END: u8 = 1 << 4;

fn flags(index: &Index) -> u8 {
    let state = match index.state {
        State::Building => 0,
        State::Ready => 1,
        State::Invalid => 2,
    };
    let flag = |on: bool, bit: u8| if on { bit } else { 0 };
    state
        | flag(index.behind, BEHIND)
        | flag(index.start.is_some(), START)
        | flag(index.end.is_some(), END)
}

fn put_segments(out: &mut Vec<u8>, segments: &[Segment], packs: &[PackRef]) -> Result<()> {
    put_varint(out, segments.len() as u64);
    for s in segments {
        let pack = packs.binary_search(&s.at.pack);
        let pack = pack.map_err(|_| Error::Internal("a pack that is not in the set"))?;
        for v in [
            pack as u64,
            u64::from(s.at.key_version),
            s.at.region.offset,
            s.at.region.len,
            u64::from(s.at.region.table),
            s.at.region.paged,
            s.heap,
        ] {
            put_varint(out, v);
        }
    }
    Ok(())
}

impl IndexSet {
    /// The set as bytes, authenticated under `mac`.
    pub fn encode(&self, mac: &MacKey) -> Result<Vec<u8>> {
        let packs: Vec<PackRef> = self.packs().into_iter().collect();
        let mut out = Vec::with_capacity(64 + packs.len() * 24 + self.indexes.len() * 256);
        out.extend_from_slice(MAGIC);
        out.push(FORMAT);
        put_varint(&mut out, self.bucket);
        put_varint(&mut out, self.position);
        put_varint(&mut out, self.log);
        put_varint(&mut out, self.shift);
        put_varint(&mut out, self.builds);
        put_varint(&mut out, packs.len() as u64);
        for p in &packs {
            put_varint(&mut out, p.bucket);
            out.extend_from_slice(&p.id.to_be_bytes());
        }
        put_varint(&mut out, self.indexes.len() as u64);
        for (&(db, id), index) in &self.indexes {
            for v in [
                db,
                id,
                index.build,
                index.built_from,
                index.horizon,
                index.reached,
            ] {
                put_varint(&mut out, v);
            }
            put_varint(&mut out, index.about.len() as u64);
            out.extend_from_slice(&index.about);
            out.push(flags(index));
            for bound in index.start.iter().chain(&index.end) {
                bound.encode(&mut out);
            }
            put_segments(&mut out, &index.segments, &packs)?;
            if index.state == State::Building {
                put_segments(&mut out, &index.built, &packs)?;
            }
        }
        let tag = mac.sign(&out);
        out.extend_from_slice(&tag);
        if out.len() > MAX_BYTES {
            return Err(Error::TooLarge("a bucket's search indexes"));
        }
        Ok(out)
    }

    /// The set of `bucket` that `bytes` are. Refuses bytes not made by [`IndexSet::encode`]
    /// under the same key.
    pub fn decode(bucket: u64, bytes: &[u8], mac: &MacKey) -> Result<IndexSet> {
        let body = bytes
            .len()
            .checked_sub(MAC)
            .filter(|_| bytes.len() <= MAX_BYTES);
        let Some((body, tag)) = body.map(|n| bytes.split_at(n)) else {
            return Err(Error::Corrupt("search set length"));
        };
        mac.verify(body, tag).map_err(|_| Error::Checksum)?;
        let set = parse(body)?;
        if set.bucket != bucket {
            return Err(Error::Corrupt("search set of another bucket"));
        }
        Ok(set)
    }
}

fn u32_of(c: &mut Cursor<'_>) -> Result<u32> {
    Ok(c.len(u32::MAX as usize)? as u32)
}

/// Reads the body. The MAC was checked, so what is refused here is a bug or another version.
pub(super) fn parse(body: &[u8]) -> Result<IndexSet> {
    let mut c = Cursor::new(body);
    if c.take(MAGIC.len())? != MAGIC || c.u8()? != FORMAT {
        return Err(Error::Corrupt("search set format"));
    }
    let (bucket, position) = (c.varint()?, c.varint()?);
    let (log, shift, builds) = (c.varint()?, c.varint()?, c.varint()?);
    let mut packs: Vec<PackRef> = Vec::new();
    // A count is trusted for nothing: each entry takes bytes that are there.
    for _ in 0..c.varint()? {
        let bucket = c.varint()?;
        let hi = u128::from(c.u64_be()?);
        let id = hi << 64 | u128::from(c.u64_be()?);
        let pack = PackRef { bucket, id };
        if packs.last().is_some_and(|last| *last >= pack) {
            return Err(Error::Corrupt("search set's packs"));
        }
        packs.push(pack);
    }
    let mut set = IndexSet::new(bucket, position);
    (set.log, set.shift, set.builds) = (log, shift, builds);
    let mut used = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for _ in 0..c.varint()? {
        let key = (c.varint()?, c.varint()?);
        let index = index(&mut c, &packs, &mut used)?;
        let ordered = set.indexes.last_key_value().is_none_or(|(k, _)| *k < key);
        // One that lacks a commit and does not say so would be searched.
        let invalid = index.state == State::Invalid;
        let lags = !invalid && index.reached != position;
        let build = index.build <= builds && seen.insert(index.build);
        if !ordered
            || !build
            || index.reached > position
            || lags != index.behind
            || invalid && !index.segments.is_empty()
        {
            return Err(Error::Corrupt("search set's indexes"));
        }
        set.indexes.insert(key, index);
    }
    if !c.is_empty() || used.len() != packs.len() {
        return Err(Error::Corrupt("search set's length"));
    }
    Ok(set)
}

fn index(c: &mut Cursor<'_>, packs: &[PackRef], used: &mut BTreeSet<usize>) -> Result<Index> {
    let build = c.varint()?;
    let (built_from, horizon, reached) = (c.varint()?, c.varint()?, c.varint()?);
    let about = c.len(MAX_BYTES)?;
    let about = c.take(about)?.into();
    let flags = c.u8()?;
    let state = match flags & STATE {
        0 => State::Building,
        1 => State::Ready,
        2 => State::Invalid,
        _ => return Err(Error::Corrupt("search index state")),
    };
    if flags & !(STATE | BEHIND | START | END) != 0 {
        return Err(Error::Corrupt("search index flags"));
    }
    let mut bound = |bit| (flags & bit != 0).then(|| Bound::decode(c)).transpose();
    let (start, end) = (bound(START)?, bound(END)?);
    let segments = segments(c, packs, used)?;
    let built = match state {
        State::Building => self::segments(c, packs, used)?,
        _ => Vec::new(),
    };
    Ok(Index {
        build,
        about,
        start,
        end,
        state,
        behind: flags & BEHIND != 0,
        built_from,
        horizon,
        reached,
        segments,
        built,
    })
}

fn segments(
    c: &mut Cursor<'_>,
    packs: &[PackRef],
    used: &mut BTreeSet<usize>,
) -> Result<Vec<Segment>> {
    let n = c.len(MAX_SEGMENTS)?;
    let mut segments = Vec::with_capacity(n);
    for _ in 0..n {
        let pack = c.len(packs.len().saturating_sub(1))?;
        let name = packs
            .get(pack)
            .ok_or(Error::Corrupt("search pack number"))?;
        used.insert(pack);
        let key_version = u32_of(c)?;
        let region = Region {
            offset: c.varint()?,
            len: c.varint()?,
            table: u32_of(c)?,
            paged: c.varint()?,
        };
        region.check()?;
        segments.push(Segment {
            at: Placed {
                pack: *name,
                key_version,
                region,
            },
            heap: c.varint()?,
        });
    }
    Ok(segments)
}
