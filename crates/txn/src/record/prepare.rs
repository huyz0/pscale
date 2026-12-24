//! The records of a transaction over several groups (decision OQ-65): each group's prepare, and
//! its outcome. Both begin with a `u64` of all ones, which no commit record does: that is
//! `Timestamp::MAX`, never a commit's. Then a kind byte and the fields, big-endian.

use pscale_clock::Timestamp;

use super::{len32, take, take_u32};
use crate::reads::{End, Reads};
use crate::{LockMode, TxnId, Write};

/// The most groups one transaction may prepare in.
pub const MAX_GROUPS: usize = 64;

const PREPARE: u8 = 1;
const OUTCOME: u8 = 2;
/// A prepare with a [`Serial`] at its end.
const SERIAL: u8 = 3;
/// The length of a value that is none: a delete, or a row that has no new key.
const NONE: u32 = u32::MAX;

/// The name of a transaction's part in one group: the leader that opened it, by its term, and its
/// id there. No two are ever the same, and no later leader can open one of an earlier one's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Branch {
    /// The group.
    pub group: u64,
    /// The term its leader opened it in.
    pub term: u64,
    /// The transaction's id on that leader.
    pub id: TxnId,
}

/// A row that left its key: the key, and its new one, none if it was deleted before another row
/// took the key.
pub type MovedRow = (Box<[u8]>, Option<Box<[u8]>>);

/// All a group needs to finish its part of a transaction whatever becomes of its leader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prepare {
    /// This part.
    pub branch: Branch,
    /// The part in the group that decides; the same as `branch` in that one.
    pub decider: Branch,
    /// In the deciding group every other part, else empty.
    pub others: Vec<Branch>,
    /// The transaction commits at this timestamp or above.
    pub ts: Timestamp,
    /// The final write per key, in key order; `None` deletes.
    pub writes: Vec<Write>,
    /// Every key it holds a lock on, written or not, in key order.
    pub locks: Vec<(Box<[u8]>, LockMode)>,
    /// Its moved rows, in the order they moved.
    pub moves: Vec<MovedRow>,
    /// At SERIALIZABLE.
    pub serial: Option<Serial>,
}

/// What a prepared SERIALIZABLE transaction holds beside its locks (decision OQ-79).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Serial {
    /// Its snapshot, the same in every group: of two in each other's way the older waits.
    pub snapshot: Timestamp,
    /// What it read in this group: nobody commits a write of it before the outcome.
    pub reads: Reads,
}

/// What became of a prepared transaction, as one group logs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// The group's part.
    pub branch: Branch,
    /// The database its prepare was logged under.
    pub db: u64,
    /// The log index of its prepare.
    pub prepared_at: u64,
    /// The commit timestamp; none if it aborted.
    pub commit_ts: Option<Timestamp>,
    /// In the deciding group the other parts, which may still ask; else empty.
    pub others: Vec<Branch>,
    /// Every other part has logged each outcome this group logged below this index.
    pub keep_from: u64,
}

fn mode_byte(mode: Option<LockMode>) -> u8 {
    match mode {
        None => 0,
        Some(LockMode::KeyShare) => 1,
        Some(LockMode::Share) => 2,
        Some(LockMode::NoKeyUpdate) => 3,
        Some(LockMode::Update) => 4,
    }
}

fn mode_of(byte: u8) -> Option<Option<LockMode>> {
    Some(match byte {
        0 => None,
        1 => Some(LockMode::KeyShare),
        2 => Some(LockMode::Share),
        3 => Some(LockMode::NoKeyUpdate),
        4 => Some(LockMode::Update),
        _ => return None,
    })
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn put_len(out: &mut Vec<u8>, n: usize) {
    out.extend_from_slice(&len32(n).to_be_bytes());
}

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    put_len(out, b.len());
    out.extend_from_slice(b);
}

fn put_optional(out: &mut Vec<u8>, b: Option<&[u8]>) {
    match b {
        Some(b) => put_bytes(out, b),
        None => out.extend_from_slice(&NONE.to_be_bytes()),
    }
}

fn put_branch(out: &mut Vec<u8>, b: &Branch) {
    for v in [b.group, b.term, b.id] {
        put_u64(out, v);
    }
}

fn put_branches(out: &mut Vec<u8>, all: &[Branch]) {
    debug_assert!(all.len() < MAX_GROUPS);
    out.push(all.len() as u8);
    all.iter().for_each(|b| put_branch(out, b));
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Option<u8> {
        let (&b, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(b)
    }

    fn u64(&mut self) -> Option<u64> {
        let (head, rest) = self.0.split_first_chunk::<8>()?;
        self.0 = rest;
        Some(u64::from_be_bytes(*head))
    }

    fn len(&mut self) -> Option<u32> {
        take_u32(&mut self.0)
    }

    fn bytes(&mut self) -> Option<Box<[u8]>> {
        let n = self.len()? as usize;
        take(&mut self.0, n).map(Box::from)
    }

    fn optional(&mut self) -> Option<Option<Box<[u8]>>> {
        match self.len()? {
            NONE => Some(None),
            n => take(&mut self.0, n as usize).map(|b| Some(Box::from(b))),
        }
    }

    fn branch(&mut self) -> Option<Branch> {
        Some(Branch {
            group: self.u64()?,
            term: self.u64()?,
            id: self.u64()?,
        })
    }

    fn branches(&mut self) -> Option<Vec<Branch>> {
        let n = usize::from(self.byte()?);
        (n < MAX_GROUPS).then(|| (0..n).map(|_| self.branch()).collect())?
    }

    fn end<T>(self, v: T) -> Option<T> {
        self.0.is_empty().then_some(v)
    }
}

/// What follows the mark and the kind of a record of `kind`; none if it is another's.
fn body(bytes: &[u8], kind: u8) -> Option<Reader<'_>> {
    let mut r = Reader(bytes);
    (r.u64()? == u64::MAX && r.byte()? == kind).then_some(r)
}

/// Whether `bytes` is not a commit record but one of these.
pub(crate) fn is_marked(bytes: &[u8]) -> bool {
    bytes.starts_with(&u64::MAX.to_be_bytes())
}

/// Whether the keys of `list` grow, `key` the next.
fn grows<T>(list: &[(Box<[u8]>, T)], key: &[u8]) -> bool {
    list.last().is_none_or(|(last, _)| **last < *key)
}

impl Prepare {
    /// A key it wrote, locked or read, which says whose database it is of.
    pub fn first_key(&self) -> Option<&[u8]> {
        let written = self.writes.first().map(|(k, _)| &**k);
        let held = || self.locks.first().map(|(k, _)| &**k);
        let read = || self.serial.as_ref()?.reads.first_key();
        written.or_else(held).or_else(read)
    }

    /// Appends the record's log bytes to `out`. A lock on a written key costs a byte: its key is
    /// in the write.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        put_u64(out, u64::MAX);
        out.push(if self.serial.is_some() {
            SERIAL
        } else {
            PREPARE
        });
        put_u64(out, self.ts.as_u64());
        put_branch(out, &self.branch);
        put_branch(out, &self.decider);
        put_branches(out, &self.others);
        put_len(out, self.moves.len());
        for (old, new) in &self.moves {
            put_bytes(out, old);
            put_optional(out, new.as_deref());
        }
        put_len(out, self.writes.len());
        for (key, value) in &self.writes {
            out.push(mode_byte(self.lock_of(key)));
            put_bytes(out, key);
            put_optional(out, value.as_deref());
        }
        let only = || self.locks.iter().filter(|(k, _)| !self.is_written(k));
        put_len(out, only().count());
        for (key, mode) in only() {
            out.push(mode_byte(Some(*mode)));
            put_bytes(out, key);
        }
        if let Some(s) = &self.serial {
            s.encode_into(out);
        }
    }

    fn lock_of(&self, key: &[u8]) -> Option<LockMode> {
        let at = self.locks.binary_search_by(|(k, _)| (**k).cmp(key)).ok()?;
        Some(self.locks[at].1)
    }

    fn is_written(&self, key: &[u8]) -> bool {
        let at = self.writes.binary_search_by(|(k, _)| (**k).cmp(key));
        at.is_ok()
    }

    /// Reads a record that is all of `bytes`; none if it is not a prepare.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let serial = body(bytes, SERIAL);
        let is_serial = serial.is_some();
        let mut r = serial.or_else(|| body(bytes, PREPARE))?;
        let ts = Timestamp::from_u64(r.u64()?);
        let (branch, decider, others) = (r.branch()?, r.branch()?, r.branches()?);
        let moves = (0..r.len()?)
            .map(|_| Some((r.bytes()?, r.optional()?)))
            .collect::<Option<_>>()?;
        let mut writes: Vec<Write> = Vec::new();
        let mut held: Vec<(Box<[u8]>, LockMode)> = Vec::new();
        for _ in 0..r.len()? {
            let mode = mode_of(r.byte()?)?;
            let key = r.bytes()?;
            if !grows(&writes, &key) {
                return None;
            }
            held.extend(mode.map(|m| (key.clone(), m)));
            writes.push((key, r.optional()?));
        }
        let mut only: Vec<(Box<[u8]>, LockMode)> = Vec::new();
        for _ in 0..r.len()? {
            let mode = mode_of(r.byte()?)??;
            let key = r.bytes()?;
            if !grows(&only, &key) || writes.binary_search_by(|(k, _)| k.cmp(&key)).is_ok() {
                return None;
            }
            only.push((key, mode));
        }
        held.extend(only);
        held.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let serial = match is_serial {
            true => Some(Serial::decode(&mut r)?),
            false => None,
        };
        r.end(Prepare {
            branch,
            decider,
            others,
            ts,
            writes,
            locks: held,
            moves,
            serial,
        })
    }
}

/// How a range that was read ends.
const ITSELF: u8 = 0;
const BEFORE: u8 = 1;
const OPEN: u8 = 2;

impl Serial {
    fn encode_into(&self, out: &mut Vec<u8>) {
        put_u64(out, self.snapshot.as_u64());
        put_len(out, self.reads.len());
        for (start, end) in self.reads.iter() {
            let kind = match end {
                End::Itself => ITSELF,
                End::Before(_) => BEFORE,
                End::Open => OPEN,
            };
            out.push(kind);
            put_bytes(out, start);
            if let End::Before(k) = end {
                put_bytes(out, k);
            }
        }
    }

    fn decode(r: &mut Reader<'_>) -> Option<Self> {
        let snapshot = Timestamp::from_u64(r.u64()?);
        let mut all = Vec::new();
        for _ in 0..r.len()? {
            let kind = r.byte()?;
            let start = r.bytes()?;
            let end = match kind {
                ITSELF => End::Itself,
                BEFORE => End::Before(r.bytes()?),
                OPEN => End::Open,
                _ => return None,
            };
            all.push((start, end));
        }
        let reads = Reads::from_ranges(all)?;
        Some(Serial { snapshot, reads })
    }
}

impl Outcome {
    /// Appends the record's log bytes to `out`.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        put_u64(out, u64::MAX);
        out.push(OUTCOME);
        put_branch(out, &self.branch);
        // Zero is no commit's timestamp.
        let ts = self.commit_ts.map_or(0, Timestamp::as_u64);
        for v in [self.db, self.prepared_at, ts, self.keep_from] {
            put_u64(out, v);
        }
        put_branches(out, &self.others);
    }

    /// Reads a record that is all of `bytes`; none if it is not an outcome.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = body(bytes, OUTCOME)?;
        let o = Outcome {
            branch: r.branch()?,
            db: r.u64()?,
            prepared_at: r.u64()?,
            commit_ts: Some(Timestamp::from_u64(r.u64()?)).filter(|t| *t != Timestamp::ZERO),
            keep_from: r.u64()?,
            others: r.branches()?,
        };
        r.end(o)
    }
}

#[cfg(test)]
mod tests;
