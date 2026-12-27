//! The on-disk records. Every flush starts on a 4 KiB boundary and is a run of frames:
//!
//! ```text
//! frame:  len u32 | crc u32 | seq u64 | kind u8 | body        (len counts seq, kind and body)
//! crc:    CRC32C over seq, kind and body
//! ```
//!
//! A flush ends with an `End` frame naming its sequence number and record count, then zeros to
//! the next 4 KiB boundary, skipped unread; a zero `len` where a flush would start is the end of
//! the data. Records apply only once their flush's `End` is read, so a reopen sees whole
//! flushes. All integers are little-endian.

use std::collections::BTreeSet;

use bytes::Bytes;
use crc_fast::{CrcAlgorithm, Digest};
use pscale_raft::{Entry, EntryKind, HardState, Index, Membership, NodeId, Term};

/// The block every flush starts on and is padded to.
pub const BLOCK: usize = 4096;

const ENTRY: u8 = 1;
const HARD_STATE: u8 = 2;
const COMMIT: u8 = 3;
const TRUNCATE: u8 = 4;
const PURGE: u8 = 5;
const END: u8 = 6;
const RESUME: u8 = 7;
const FORGET: u8 = 8;

/// One decoded record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Record {
    Entry(u64, Entry),
    HardState(u64, HardState),
    Commit(u64, Index),
    Truncate(u64, Index),
    Purge(u64, Index, Term),
    End(u64),
    Resume(u64, u64),
    Forget(u64),
}

pub(crate) fn crc32c(data: &[u8]) -> u32 {
    let mut d = Digest::new(CrcAlgorithm::Crc32Iscsi);
    d.update(data);
    d.finalize() as u32
}

/// Encodes frames into a buffer, in place: no allocation per record once the buffer has grown.
pub(crate) struct Encoder<'a> {
    pub out: &'a mut Vec<u8>,
    pub seq: u64,
}

/// Appends an entry's record up to its payload.
fn entry_head(o: &mut Vec<u8>, group: u64, e: &Entry) {
    put64(o, group);
    put64(o, e.term);
    put64(o, e.index);
    match &e.kind {
        EntryKind::Normal => o.push(0),
        EntryKind::Noop => o.push(1),
        EntryKind::Config(m) => {
            o.push(2);
            put_membership(o, m);
        }
    }
    o.extend_from_slice(&(e.data.len() as u32).to_le_bytes());
}

impl Encoder<'_> {
    fn frame(&mut self, kind: u8, body: impl FnOnce(&mut Vec<u8>)) {
        self.frame_before(kind, body, &[]);
    }

    /// A frame whose body goes on with `rest`, which the caller has written behind it.
    fn frame_before(&mut self, kind: u8, body: impl FnOnce(&mut Vec<u8>), rest: &[u8]) {
        let start = self.out.len();
        self.out.extend_from_slice(&[0; 8]);
        self.out.extend_from_slice(&self.seq.to_le_bytes());
        self.out.push(kind);
        body(self.out);
        let len = (self.out.len() - start - 8 + rest.len()) as u32;
        let mut crc = Digest::new(CrcAlgorithm::Crc32Iscsi);
        crc.update(&self.out[start + 8..]);
        if !rest.is_empty() {
            crc.update(rest);
        }
        let crc = crc.finalize() as u32;
        self.out[start..start + 4].copy_from_slice(&len.to_le_bytes());
        self.out[start + 4..start + 8].copy_from_slice(&crc.to_le_bytes());
    }

    pub fn entry(&mut self, group: u64, e: &Entry) {
        self.frame(ENTRY, |o| {
            entry_head(o, group, e);
            o.extend_from_slice(&e.data);
        });
    }

    /// [`Encoder::entry`] up to the entry's payload, which is to follow.
    pub fn entry_before_data(&mut self, group: u64, e: &Entry) {
        self.frame_before(ENTRY, |o| entry_head(o, group, e), &e.data);
    }

    pub fn hard_state(&mut self, group: u64, hs: &HardState) {
        self.frame(HARD_STATE, |o| {
            put64(o, group);
            put64(o, hs.term);
            put_opt(o, hs.vote);
            put64(o, hs.commit);
            put64(o, hs.epoch);
            put64(o, hs.promised);
            match hs.promised_to {
                None => o.push(0),
                Some((n, adopted)) => {
                    o.push(1 + u8::from(adopted));
                    put64(o, n);
                }
            }
            put_membership(o, &hs.membership);
            put64(o, hs.conf_index);
        });
    }

    pub fn commit(&mut self, group: u64, index: Index) {
        self.frame(COMMIT, |o| {
            put64(o, group);
            put64(o, index);
        });
    }

    pub fn truncate(&mut self, group: u64, after: Index) {
        self.frame(TRUNCATE, |o| {
            put64(o, group);
            put64(o, after);
        });
    }

    pub fn purge(&mut self, group: u64, index: Index, term: Term) {
        self.frame(PURGE, |o| {
            put64(o, group);
            put64(o, index);
            put64(o, term);
        });
    }

    /// Replay resumes in this file: `file` from `offset` on is a cut tail.
    pub fn resume(&mut self, file: u64, offset: u64) {
        self.frame(RESUME, |o| {
            put64(o, file);
            put64(o, offset);
        });
    }

    /// The group left this node: nothing of it is kept.
    pub fn forget(&mut self, group: u64) {
        self.frame(FORGET, |o| put64(o, group));
    }

    pub fn end(&mut self, records: u64) {
        self.frame(END, |o| put64(o, records));
    }
}

fn put64(o: &mut Vec<u8>, v: u64) {
    o.extend_from_slice(&v.to_le_bytes());
}

fn put_opt(o: &mut Vec<u8>, v: Option<NodeId>) {
    match v {
        None => o.push(0),
        Some(n) => {
            o.push(1);
            put64(o, n);
        }
    }
}

fn put_set(o: &mut Vec<u8>, s: &BTreeSet<NodeId>) {
    o.extend_from_slice(&(s.len() as u16).to_le_bytes());
    for &n in s {
        put64(o, n);
    }
}

fn put_membership(o: &mut Vec<u8>, m: &Membership) {
    put_set(o, &m.voters);
    put_set(o, &m.outgoing);
    put_set(o, &m.learners);
}

/// What reading a frame at an offset found.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Read {
    /// A valid frame: its sequence number, the record and the frame's length.
    Frame(u64, Record, usize),
    /// Zero length: nothing was written here.
    Pad,
    /// Past the data, or a frame that does not check out.
    Bad,
}

/// Reads the frame at `at` of `file`, a shared buffer whose entries' data are slices of it.
pub(crate) fn read_frame(file: &Bytes, at: usize) -> Read {
    let Some(h) = file.get(at..at + 8) else {
        return Read::Bad;
    };
    let len = u32::from_le_bytes(h[..4].try_into().expect("4 bytes")) as usize;
    if len == 0 {
        return Read::Pad;
    }
    let crc = u32::from_le_bytes(h[4..8].try_into().expect("4 bytes"));
    let Some(body) = file.get(at + 8..at + 8 + len) else {
        return Read::Bad;
    };
    if len < 9 || crc32c(body) != crc {
        return Read::Bad;
    }
    let seq = u64::from_le_bytes(body[..8].try_into().expect("8 bytes"));
    let mut r = Reader {
        file,
        pos: at + 8 + 9,
        end: at + 8 + len,
    };
    let rec = match body[8] {
        ENTRY => r.entry(),
        HARD_STATE => r.hard_state(),
        COMMIT => r.pair().map(|(g, i)| Record::Commit(g, i)),
        TRUNCATE => r.pair().map(|(g, i)| Record::Truncate(g, i)),
        PURGE => r
            .pair()
            .and_then(|(g, i)| Some(Record::Purge(g, i, r.u64()?))),
        END => r.u64().map(Record::End),
        RESUME => r.pair().map(|(f, o)| Record::Resume(f, o)),
        FORGET => r.u64().map(Record::Forget),
        _ => None,
    };
    match rec {
        Some(rec) if r.pos == r.end => Read::Frame(seq, rec, 8 + len),
        _ => Read::Bad,
    }
}

struct Reader<'a> {
    file: &'a Bytes,
    pos: usize,
    end: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        if self.pos + n > self.end {
            return None;
        }
        let s = &self.file[self.pos..self.pos + n];
        self.pos += n;
        Some(s)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u64(&mut self) -> Option<u64> {
        self.take(8)
            .map(|b| u64::from_le_bytes(b.try_into().expect("8 bytes")))
    }

    fn pair(&mut self) -> Option<(u64, u64)> {
        Some((self.u64()?, self.u64()?))
    }

    fn set(&mut self) -> Option<BTreeSet<NodeId>> {
        let n = u16::from_le_bytes(self.take(2)?.try_into().expect("2 bytes"));
        (0..n).map(|_| self.u64()).collect()
    }

    fn membership(&mut self) -> Option<Membership> {
        Some(Membership {
            voters: self.set()?,
            outgoing: self.set()?,
            learners: self.set()?,
        })
    }

    fn entry(&mut self) -> Option<Record> {
        let group = self.u64()?;
        let term = self.u64()?;
        let index = self.u64()?;
        let kind = match self.u8()? {
            0 => EntryKind::Normal,
            1 => EntryKind::Noop,
            2 => EntryKind::Config(self.membership()?),
            _ => return None,
        };
        let len = u32::from_le_bytes(self.take(4)?.try_into().expect("4 bytes")) as usize;
        let start = self.pos;
        self.take(len)?;
        let data = self.file.slice(start..start + len);
        Some(Record::Entry(
            group,
            Entry {
                term,
                index,
                kind,
                data,
            },
        ))
    }

    fn hard_state(&mut self) -> Option<Record> {
        let group = self.u64()?;
        let term = self.u64()?;
        let vote = match self.u8()? {
            0 => None,
            1 => Some(self.u64()?),
            _ => return None,
        };
        let commit = self.u64()?;
        let epoch = self.u64()?;
        let promised = self.u64()?;
        let promised_to = match self.u8()? {
            0 => None,
            t @ (1 | 2) => Some((self.u64()?, t == 2)),
            _ => return None,
        };
        let membership = self.membership()?;
        let conf_index = self.u64()?;
        Some(Record::HardState(
            group,
            HardState {
                term,
                vote,
                commit,
                epoch,
                promised,
                promised_to,
                membership,
                conf_index,
            },
        ))
    }
}

/// `n` rounded up to the next block.
pub(crate) fn align_up(n: usize) -> usize {
    n.div_ceil(BLOCK) * BLOCK
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame of `body` with a correct length and CRC.
    fn framed(body: &[u8]) -> Bytes {
        let mut f = (body.len() as u32).to_le_bytes().to_vec();
        f.extend_from_slice(&crc32c(body).to_le_bytes());
        f.extend_from_slice(body);
        Bytes::from(f)
    }

    #[test]
    fn a_frame_with_a_valid_crc_but_a_bad_shape_is_bad() {
        let mut commit = 7u64.to_le_bytes().to_vec();
        commit.push(COMMIT);
        commit.extend_from_slice(&3u64.to_le_bytes());
        commit.extend_from_slice(&9u64.to_le_bytes());
        assert!(matches!(
            read_frame(&framed(&commit), 0),
            Read::Frame(7, Record::Commit(3, 9), _)
        ));
        // Too short for a sequence number and a kind.
        assert!(matches!(read_frame(&framed(&commit[..8]), 0), Read::Bad));
        // Bytes left over after the record.
        let mut longer = commit.clone();
        longer.extend_from_slice(&[0; 4]);
        assert!(matches!(read_frame(&framed(&longer), 0), Read::Bad));
    }
}
