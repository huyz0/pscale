//! A commit record's bytes in the group's log, and replaying them on a follower or a new
//! leader without building the record: `commit_ts u64 | writes u32 | (klen u32 | key |
//! vlen u32 | value)*`, big-endian, `vlen` of `u32::MAX` for a delete.

mod prepare;

use std::fmt;
use std::sync::Arc;

use pscale_bucket::sheet::SHEET_ROWS;
use pscale_bucket::{ApplyError, Sheet};
use pscale_clock::Timestamp;

use crate::{CommitRecord, Engine, Write};

pub(crate) use prepare::is_marked;
pub use prepare::{Branch, MAX_GROUPS, MovedRow, Outcome, Prepare, Serial};

const DELETE: u32 = u32::MAX;

/// Why a logged record could not be replayed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordError {
    /// Not a commit record of this format: nothing of it was applied.
    Malformed,
    /// A version below a key's newest: the log was applied out of order.
    OutOfOrder(ApplyError),
    /// The log goes with files, and this replica was opened without: it would answer without
    /// the rows that are in them.
    NoFiles,
    /// An outcome whose prepare this log should have and did not.
    NoPrepare,
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecordError::Malformed => f.write_str("malformed commit record"),
            RecordError::NoFiles => f.write_str("the log goes with files that were not given"),
            RecordError::NoPrepare => f.write_str("the outcome of a transaction never prepared"),
            RecordError::OutOfOrder(e) => write!(f, "commit record out of order: {e}"),
        }
    }
}

impl std::error::Error for RecordError {}

impl CommitRecord {
    /// The key of its first write.
    pub(crate) fn first_key(&self) -> Option<&[u8]> {
        let first = self.writes.first().map(|(k, _)| &**k);
        first.or_else(|| self.filled.first_key())
    }

    /// The bytes [`CommitRecord::encode_into`] appends.
    pub fn encoded_len(&self) -> usize {
        let one = |(k, v): &Write| 8 + k.len() + v.as_ref().map_or(0, |v| v.len());
        let writes = self.writes.iter().map(one).sum::<usize>();
        let sheets = self.filled.sheets().map(|s| s.bytes().len());
        12 + writes + sheets.sum::<usize>()
    }

    /// Appends the record's log bytes to `out`, reserving them first.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.reserve(self.encoded_len());
        out.extend_from_slice(&self.commit_ts.as_u64().to_be_bytes());
        out.extend_from_slice(&len32(self.writes.len() + self.filled.rows()).to_be_bytes());
        for (k, v) in &self.writes {
            out.extend_from_slice(&len32(k.len()).to_be_bytes());
            out.extend_from_slice(k);
            match v {
                Some(v) => {
                    out.extend_from_slice(&len32(v.len()).to_be_bytes());
                    out.extend_from_slice(v);
                }
                None => out.extend_from_slice(&DELETE.to_be_bytes()),
            }
        }
        // They lie in memory as they are written here.
        for sheet in self.filled.sheets() {
            out.extend_from_slice(sheet.bytes());
        }
    }
}

/// A key or value length: a write set is bounded far below 4 GiB (`max_write_bytes`).
fn len32(n: usize) -> u32 {
    u32::try_from(n).expect("a write set below 4 GiB")
}

/// Splits a `u32` off the front of `b`.
fn take_u32(b: &mut &[u8]) -> Option<u32> {
    let (head, rest) = b.split_first_chunk::<4>()?;
    *b = rest;
    Some(u32::from_be_bytes(*head))
}

fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    if b.len() < n {
        return None;
    }
    let (head, rest) = b.split_at(n);
    *b = rest;
    Some(head)
}

/// Checks the whole record in `bytes`: its commit timestamp and write count, or `None`.
fn parse(bytes: &[u8]) -> Option<(Timestamp, u32)> {
    let mut b = bytes;
    let ts = u64::from_be_bytes(*b.split_first_chunk::<8>()?.0);
    b = &b[8..];
    let n = take_u32(&mut b)?;
    for _ in 0..n {
        let k = take_u32(&mut b)? as usize;
        take(&mut b, k)?;
        let v = take_u32(&mut b)?;
        if v != DELETE {
            take(&mut b, v as usize)?;
        }
    }
    b.is_empty().then_some((Timestamp::from_u64(ts), n))
}

impl Engine {
    /// Replays a logged record's bytes, as [`Engine::replay`] does a record, without
    /// building it: the memtable copies each key and value once. A malformed record applies
    /// nothing. Returns the record's commit timestamp.
    pub fn replay_encoded(&mut self, bytes: &[u8]) -> Result<Timestamp, RecordError> {
        let (ts, n) = parse(bytes).ok_or(RecordError::Malformed)?;
        self.raise_floor(ts);
        let mut b = &bytes[12..];
        let mut left = n as usize;
        // How many of the next writes are known to be no sheet's.
        let mut alone = 0;
        while left > 0 {
            if alone == 0 && left >= SHEET_ROWS {
                match Sheet::of_record(b, left) {
                    Ok((sheet, rest)) => {
                        left -= sheet.len();
                        b = rest;
                        let done = self.replay_sheet(ts, &Arc::new(sheet));
                        done.map_err(RecordError::OutOfOrder)?;
                        continue;
                    }
                    Err(few) => alone = few,
                }
            }
            let (key, value) = next_write(&mut b);
            self.replay_write(key, ts, value)
                .map_err(RecordError::OutOfOrder)?;
            left -= 1;
            alone = alone.saturating_sub(1);
        }
        Ok(ts)
    }
}

/// The next write of a record [`parse`] accepted.
fn next_write<'a>(b: &mut &'a [u8]) -> (&'a [u8], Option<&'a [u8]>) {
    let parsed = "parsed before";
    let k = take_u32(b).expect(parsed) as usize;
    let key = take(b, k).expect(parsed);
    let v = take_u32(b).expect(parsed);
    let value = (v != DELETE).then(|| take(b, v as usize).expect(parsed));
    (key, value)
}
