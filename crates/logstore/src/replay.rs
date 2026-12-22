//! Reading the files back at startup: whole flushes in order, a torn tail cut, a damaged
//! synced record reported.
//!
//! Data that does not check out is a torn tail when no frame of a later flush follows it (frames
//! of the same unsynced flush may survive in any block order), or when a later file starts with
//! a `Resume` naming exactly that place (written by the open that cut it). A frame of a later
//! flush after it makes it corruption: a later flush is only written once the earlier one is
//! synced. Live files must be numbered without holes.

use std::collections::BTreeMap;
use std::io;

use bytes::Bytes;
use pscale_raft::{Entry, HardState, Index, Term};
use pscale_sim::LogDisk;

use crate::format::{BLOCK, Read, Record, align_up, read_frame};

/// One group's log as it was persisted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupLog {
    /// Its hard state (with the latest persisted commit index).
    pub hard_state: HardState,
    /// The purge point: entries up to it are gone.
    pub base: Index,
    /// The term at `base`.
    pub base_term: Term,
    /// The entries after `base`, contiguous.
    pub entries: Vec<Entry>,
}

/// What a reopen found that it must not hide.
#[derive(Debug)]
pub enum OpenError {
    /// The disk failed.
    Io(io::Error),
    /// A file between two live ones is gone.
    Missing {
        /// Its id.
        file: u64,
    },
    /// A group's entries jump past ones no purge accounts for: a file's records are gone.
    Gap {
        /// The group.
        group: u64,
    },
    /// A record before the tail does not check out: a synced byte changed.
    Corrupt {
        /// The file.
        file: u64,
        /// The byte offset of the bad frame.
        offset: u64,
    },
}

impl From<io::Error> for OpenError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "log store I/O: {e}"),
            Self::Missing { file } => write!(f, "log store file {file} is missing"),
            Self::Gap { group } => write!(f, "log store lost entries of group {group}"),
            Self::Corrupt { file, offset } => {
                write!(f, "log store corrupt: file {file} at {offset}")
            }
        }
    }
}

impl std::error::Error for OpenError {}

/// Everything replay learned, for the store and its caller.
/// A group being replayed.
#[derive(Debug, Default)]
pub(crate) struct Replaying {
    pub log: GroupLog,
    /// Its base was set by an entry past a gap, and no purge has covered it yet.
    gap: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Replayed {
    pub groups: BTreeMap<u64, Replaying>,
    /// Per live file, each group's highest entry index in it.
    pub files: BTreeMap<u64, BTreeMap<u64, Index>>,
    /// The highest sequence number seen anywhere, torn frames included.
    pub max_seq: u64,
    /// The last flush applied.
    last_seq: u64,
    /// Where a torn tail was cut, if one was.
    pub cut: Option<(u64, u64)>,
}

/// Where scanning a file stopped.
enum Stop {
    /// The end of its data.
    End,
    /// Data that does not check out at this offset, in the flush with this sequence number.
    Bad(usize, u64),
}

pub(crate) fn replay(disk: &mut impl LogDisk) -> Result<Replayed, OpenError> {
    let ids = disk.list()?;
    // Files are created at the highest id plus one and deleted oldest first.
    if let Some(w) = ids.windows(2).find(|w| w[1] != w[0] + 1) {
        return Err(OpenError::Missing { file: w[0] + 1 });
    }
    let mut buf = Vec::new();
    let mut images = Vec::with_capacity(ids.len());
    for &id in &ids {
        disk.read_all(id, &mut buf)?;
        images.push((id, Bytes::from(std::mem::take(&mut buf))));
    }
    let mut r = Replayed::default();
    // Every file is live until purged, even one past a cut (its bytes are garbage).
    for &id in &ids {
        r.files.entry(id).or_default();
    }
    let mut i = 0;
    while i < images.len() {
        let (id, img) = &images[i];
        match scan(*id, img, &mut r) {
            Stop::End => {
                i += 1;
            }
            Stop::Bad(at, seq) => {
                // A later file resuming from exactly here makes this a cut tail: a reopen that
                // cuts one syncs the resume as the first flush of the file it creates. The files
                // between hold no flush: one was created for the flush after the torn one, or by
                // a reopen that died before its resume was synced.
                let resumed = |(_, img): &(u64, Bytes)| resumes_from(img) == Some((*id, at as u64));
                if let Some(skip) = images[i + 1..].iter().position(resumed) {
                    i += 1 + skip;
                    continue;
                }
                // A later flush is only written once this one is synced: a frame of one proves
                // this flush was synced, so the bad bytes are damage. Frames of this same
                // flush may survive out of order; they prove nothing.
                let later = |img: &Bytes, from: usize| frames_from(img, from).any(|s| s > seq);
                if later(img, at + 1) || images[i + 1..].iter().any(|(_, l)| later(l, 0)) {
                    return Err(OpenError::Corrupt {
                        file: *id,
                        offset: at as u64,
                    });
                }
                r.cut = Some((*id, at as u64));
                break;
            }
        }
    }
    if let Some((&group, _)) = r.groups.iter().find(|(_, l)| l.gap) {
        return Err(OpenError::Gap { group });
    }
    // Copy what survives out of the file images, so they are freed now.
    for log in r.groups.values_mut() {
        for e in &mut log.log.entries {
            e.data = Bytes::copy_from_slice(&e.data);
        }
    }
    Ok(r)
}

/// Applies the whole flushes of one file; returns where it stopped.
fn scan(id: u64, img: &Bytes, r: &mut Replayed) -> Stop {
    let mut pos = 0;
    let mut pending: Vec<Record> = Vec::new();
    let mut flush_seq = r.last_seq + 1;
    loop {
        match read_frame(img, pos) {
            // The end of the data: clean only with no flush left open and nothing after.
            Read::Pad if pending.is_empty() => return end(img, pos, &pending, flush_seq),
            Read::Bad if pos >= img.len() => return end(img, pos, &pending, flush_seq),
            Read::Pad | Read::Bad => return Stop::Bad(pos, flush_seq),
            Read::Frame(seq, rec, len) => {
                r.max_seq = r.max_seq.max(seq);
                // Every frame of a flush, its end included, carries the flush's number.
                if !pending.is_empty() && seq != flush_seq {
                    return Stop::Bad(pos, flush_seq);
                }
                flush_seq = seq;
                if let Record::End(n) = rec {
                    if n != pending.len() as u64 {
                        return Stop::Bad(pos, seq);
                    }
                    for rec in pending.drain(..) {
                        apply(id, rec, r);
                    }
                    r.last_seq = seq;
                    flush_seq = seq + 1;
                    // The next flush starts on a block. The padding is skipped unread: with
                    // fewer than four bytes of it, a length read here would run into that block.
                    pos = align_up(pos + len);
                } else {
                    pending.push(rec);
                    pos += len;
                }
            }
        }
    }
}

fn end(img: &Bytes, pos: usize, pending: &[Record], flush_seq: u64) -> Stop {
    if pending.is_empty() && frames_from(img, pos).next().is_none() {
        Stop::End
    } else {
        Stop::Bad(pos, flush_seq)
    }
}

/// The sequence numbers of the valid frames starting on block boundaries at or after `at`.
fn frames_from(img: &Bytes, at: usize) -> impl Iterator<Item = u64> + '_ {
    (align_up(at)..img.len())
        .step_by(BLOCK)
        .filter_map(move |b| match read_frame(img, b) {
            Read::Frame(seq, ..) => Some(seq),
            _ => None,
        })
}

/// The place a file's first frame says replay resumes from, if it is a `Resume`.
fn resumes_from(img: &Bytes) -> Option<(u64, u64)> {
    match read_frame(img, 0) {
        Read::Frame(_, Record::Resume(f, o), _) => Some((f, o)),
        _ => None,
    }
}

fn apply(file: u64, rec: Record, r: &mut Replayed) {
    match rec {
        Record::Entry(g, e) => {
            let st = r.groups.entry(g).or_default();
            let log = &mut st.log;
            if e.index <= log.base {
                return;
            }
            let keep = (e.index - log.base - 1) as usize;
            if keep > log.entries.len() {
                // The entries between were in a file deleted once they were purged; the purge
                // record that covers them must follow, or a file is missing.
                log.entries.clear();
                log.base = e.index - 1;
                log.base_term = 0;
                st.gap = true;
            }
            log.entries.truncate(keep.min(log.entries.len()));
            let max = r.files.entry(file).or_default().entry(g).or_default();
            *max = (*max).max(e.index);
            log.entries.push(e);
        }
        Record::HardState(g, hs) => r.groups.entry(g).or_default().log.hard_state = hs,
        Record::Commit(g, c) => r.groups.entry(g).or_default().log.hard_state.commit = c,
        Record::Truncate(g, after) => {
            let log = &mut r.groups.entry(g).or_default().log;
            let keep = after.saturating_sub(log.base) as usize;
            log.entries.truncate(keep);
        }
        Record::Purge(g, index, term) => {
            let st = r.groups.entry(g).or_default();
            let log = &mut st.log;
            // At the base itself it supplies the term a gap left unknown.
            if index >= log.base {
                st.gap = false;
                let n = ((index - log.base) as usize).min(log.entries.len());
                log.entries.drain(..n);
                log.base = index;
                log.base_term = term;
            }
        }
        Record::Forget(g) => {
            r.groups.remove(&g);
            for f in r.files.values_mut() {
                f.remove(&g);
            }
        }
        Record::Resume(..) | Record::End(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::Encoder;
    use pscale_raft::EntryKind;

    fn scanned(end_seq: u64) -> (bool, usize) {
        let mut buf = Vec::new();
        let e = Entry {
            term: 1,
            index: 1,
            kind: EntryKind::Normal,
            data: Bytes::from_static(b"x"),
        };
        Encoder {
            out: &mut buf,
            seq: 5,
        }
        .entry(3, &e);
        let at = buf.len();
        Encoder {
            out: &mut buf,
            seq: end_seq,
        }
        .end(1);
        buf.resize(BLOCK, 0);
        let mut r = Replayed {
            last_seq: 4,
            ..Replayed::default()
        };
        let stop = scan(1, &Bytes::from(buf), &mut r);
        (
            r.groups.contains_key(&3),
            match stop {
                Stop::End => usize::MAX,
                Stop::Bad(pos, _) => {
                    assert_eq!(pos, at);
                    pos
                }
            },
        )
    }

    #[test]
    fn an_end_frame_closes_only_the_frames_of_its_own_flush() {
        assert_eq!(scanned(5), (true, usize::MAX));
        let (applied, _) = scanned(6);
        assert!(!applied, "an end from another flush applies nothing");
    }
}
