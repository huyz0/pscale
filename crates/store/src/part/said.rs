//! What a transaction's session says to its part on another node, and what that answers. The first
//! message opens the part; then each asks for one operation, or tells of something that needs no
//! answer.

mod keys;
mod two;

use std::borrow::Cow;
use std::ops::Bound;

use pscale_clock::Timestamp;
use pscale_sst::KeyRange;
use pscale_txlog::GroupId;
use pscale_txn::wire::{Wire, put_bytes, take_bytes};
use pscale_txn::{Branch, IfHeld, Isolation, LockMode, MAX_GROUPS, Stake, TxnName, View};
use pscale_txn::{wire_enum, wire_struct};

pub(crate) use super::rows::Rows;
use crate::limits::Limits;
use crate::{Ended, LOOKUPS, StoreError};
use keys::{put_bound, take_bound};
pub(crate) use keys::{put_some, take_key, take_key_or_none, take_some};
pub(crate) use two::{apart, both};

/// The first byte of the message that opens a part, for a node that takes other channels too.
pub const PART: u8 = 0xfe;

/// Which view of the transaction: its snapshot, and its number among the transaction's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Point {
    pub(crate) ts: Timestamp,
    pub(crate) seq: u64,
}

impl From<View> for Point {
    fn from(v: View) -> Self {
        Point {
            ts: v.ts(),
            seq: v.tag,
        }
    }
}

/// How a part begins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Opening {
    pub(crate) group: GroupId,
    pub(crate) name: TxnName,
    pub(crate) db: u64,
    pub(crate) isolation: Isolation,
    pub(crate) read_only: bool,
    pub(crate) limits: Limits,
    /// The savepoints it is inside, the outermost first.
    pub(crate) saves: Vec<u32>,
    /// The views that outlive their statement, the oldest first.
    pub(crate) pins: Vec<Point>,
}

/// What needs no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tell {
    Savepoint(u32),
    RollbackTo(u32),
    Release(u32),
    Fail,
    Pin(Point),
    Unpin(Point),
    Limits(Limits),
    /// The operation of this number is not waited for any more.
    Cancel(u64),
    /// No more is asked for of the fragment of this number.
    Leave(u64),
}

/// An operation.
#[derive(Debug)]
pub(crate) enum Op<'a> {
    Read(Point, &'a [u8]),
    /// The rows of the first of some keys.
    Reads(Point, Cow<'a, [&'a [u8]]>),
    /// The rows in the first of some short ranges.
    Few(Point, Cow<'a, [KeyRange]>),
    Latest(&'a [u8]),
    Wrote(&'a [u8]),
    Scan(ScanOf<'a>),
    Fragment(Piece<'a>),
    LockObject(&'a [u8], LockMode),
    /// The same, letting others pass while it waits.
    LockAside(&'a [u8], LockMode),
    /// The same if nobody has to be waited for: whether it did.
    TryLock(&'a [u8], LockMode),
    /// The same, for the commit timestamp of its newest version, and perhaps for a row.
    LockNewest(&'a [u8], LockMode, Option<Sought<'a>>),
    LockCurrent(Point, &'a [u8], LockMode),
    Refer(Point, &'a [u8], Option<u32>),
    Insert(&'a [u8], &'a [u8]),
    Write(&'a [u8], Option<&'a [u8]>),
    Moved(&'a [u8], &'a [u8]),
    Rows(Point, Rows<'a>),
    /// Locks of rows, what to do about one that is held, and how many are wanted.
    LockRows(Point, Rows<'a>, IfHeld, usize),
    /// Where the last keys of a range begin.
    Tail(Bound<&'a [u8]>, Bound<&'a [u8]>, usize),
    /// About how many keys a range has.
    Weigh(Bound<&'a [u8]>, Bound<&'a [u8]>),
    /// About how many bytes a range takes.
    Size(Bound<&'a [u8]>, Bound<&'a [u8]>),
    /// What it has to be committed.
    Holds,
    /// Whether merges are late there.
    Late,
    /// `COMMIT` with the parts of these groups, and how many writes were posted to each.
    Commit(Cow<'a, [(Branch, u64)]>),
}

/// The next chunk of what a fragment gives.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Piece<'a> {
    /// Which of the session's: scans and fragments are numbered together.
    pub(crate) id: u64,
    pub(crate) view: Point,
    /// What it is, if it begins with this.
    pub(crate) code: Option<&'a [u8]>,
}

/// A row that a statement asks for along with its table's lock.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sought<'a> {
    pub(crate) key: &'a [u8],
    /// A view older than the lock.
    pub(crate) view: Point,
    /// How the statement will lock the row, if it is known to: it is locked at once if nobody has to be
    /// waited for.
    pub(crate) lock: Option<LockMode>,
}

/// The next chunk of a scan.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScanOf<'a> {
    /// Which of the session's.
    pub(crate) scan: u64,
    /// None of the newest versions.
    pub(crate) view: Option<Point>,
    pub(crate) start: Bound<&'a [u8]>,
    pub(crate) end: Bound<&'a [u8]>,
    /// The last key it had.
    pub(crate) after: Option<&'a [u8]>,
}

wire_struct! {
    Point { ts, seq }
    Limits { deadlock, lock, session, prompt }
    Opening { group, name, db, isolation, read_only, limits, saves, pins }
}

wire_enum! {
    Ended {
        0 => Committed,
        1 => RolledBack,
    }
    Tell {
        0 => Savepoint(s),
        1 => RollbackTo(s),
        2 => Release(s),
        3 => Fail,
        4 => Pin(view),
        5 => Unpin(view),
        6 => Limits(limits),
        7 => Cancel(n),
        8 => Leave(id),
    }
}

/// The first byte of a message to an open part.
const TELL: u8 = 0;
const ASK: u8 = 1;
const POST: u8 = 2;
const VOTE: u8 = 3;

/// A message to an open part.
#[derive(Debug)]
pub(crate) enum Message<'a> {
    Tell(Tell),
    /// An operation, its number, and the statement it is for.
    Ask(u64, Point, Op<'a>),
    /// Row operations at a view that cannot but succeed, and that nobody waits for. If one fails, so
    /// does all that follows.
    Post(Point, Point, Rows<'a>),
    /// What another group's leader says to the part, along with what goes before it.
    Vote(pscale_txn::Message),
}

impl<'a> Message<'a> {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Message::Tell(t) => {
                out.push(TELL);
                t.put(&mut out);
            }
            Message::Ask(n, now, op) => {
                out.push(ASK);
                n.put(&mut out);
                now.put(&mut out);
                op.put(&mut out);
            }
            Message::Post(now, view, rows) => {
                out.push(POST);
                now.put(&mut out);
                view.put(&mut out);
                rows.put(&mut out);
            }
            Message::Vote(m) => {
                out.push(VOTE);
                m.put(&mut out);
            }
        }
        out
    }

    pub(crate) fn decode(mut b: &'a [u8]) -> Option<Self> {
        let b = &mut b;
        let m = match u8::take(b)? {
            TELL => Message::Tell(Wire::take(b)?),
            ASK => Message::Ask(Wire::take(b)?, Wire::take(b)?, Op::take(b)?),
            POST => Message::Post(Wire::take(b)?, Wire::take(b)?, Rows::take(b)?),
            VOTE => Message::Vote(Wire::take(b)?),
            _ => return None,
        };
        b.is_empty().then_some(m)
    }
}

impl<'a> Op<'a> {
    /// Whether it touches nothing but the rows of the database `db`, and commits with other groups
    /// than its own.
    pub(crate) fn is_of(&self, (db, group): (u64, GroupId)) -> bool {
        let id = db.to_be_bytes();
        let ours = |k: &[u8]| k.starts_with(&id);
        let bound = |b: Bound<&[u8]>| match b {
            Bound::Unbounded => false,
            Bound::Included(k) | Bound::Excluded(k) => ours(k),
        };
        match self {
            Op::Read(_, k)
            | Op::Latest(k)
            | Op::Wrote(k)
            | Op::LockObject(k, _)
            | Op::LockAside(k, _)
            | Op::TryLock(k, _)
            | Op::LockCurrent(_, k, _)
            | Op::Refer(_, k, _)
            | Op::Insert(k, _)
            | Op::Write(k, _) => ours(k),
            Op::Reads(_, keys) => keys.len() <= LOOKUPS && keys.iter().all(|k| ours(k)),
            Op::Few(_, ranges) => {
                let of = |r: &KeyRange| ours(&r.start) && r.end.as_ref().is_some_and(|e| ours(e));
                ranges.len() <= LOOKUPS && ranges.iter().all(of)
            }
            Op::LockNewest(k, _, row) => ours(k) && row.is_none_or(|r| ours(r.key)),
            Op::Moved(old, new) => ours(old) && (new.is_empty() || ours(new)),
            Op::Tail(start, end, _) | Op::Weigh(start, end) | Op::Size(start, end) => {
                bound(*start) && bound(*end)
            }
            Op::Scan(s) => bound(s.start) && bound(s.end) && s.after.is_none_or(ours),
            Op::Rows(_, rows) => rows.are_of(db),
            Op::LockRows(_, rows, ..) => rows.are_of(db) && rows.are_locks(),
            // It is told whose rows it may read.
            Op::Holds | Op::Late | Op::Fragment(_) => true,
            Op::Commit(others) => {
                let mut groups: Vec<GroupId> = others.iter().map(|(b, _)| b.group).collect();
                groups.push(group);
                groups.sort_unstable();
                groups.len() <= MAX_GROUPS && groups.windows(2).all(|w| w[0] != w[1])
            }
        }
    }

    fn put(&self, out: &mut Vec<u8>) {
        match self {
            Op::Read(view, key) => {
                out.push(0);
                view.put(out);
                put_bytes(key, out);
            }
            Op::Latest(key) => {
                out.push(1);
                put_bytes(key, out);
            }
            Op::Wrote(key) => {
                out.push(2);
                put_bytes(key, out);
            }
            Op::Scan(s) => {
                out.push(3);
                s.scan.put(out);
                s.view.put(out);
                put_bound(s.start, out);
                put_bound(s.end, out);
                put_some(s.after, out);
            }
            Op::LockObject(key, mode) | Op::LockAside(key, mode) | Op::TryLock(key, mode) => {
                out.push(match self {
                    Op::LockAside(..) => 20,
                    Op::TryLock(..) => 21,
                    _ => 4,
                });
                put_bytes(key, out);
                mode.put(out);
            }
            Op::LockCurrent(view, key, mode) => {
                out.push(5);
                view.put(out);
                put_bytes(key, out);
                mode.put(out);
            }
            Op::Insert(key, value) => {
                out.push(6);
                put_bytes(key, out);
                put_bytes(value, out);
            }
            Op::Write(key, value) => {
                out.push(7);
                put_bytes(key, out);
                put_some(*value, out);
            }
            Op::Moved(old, new) => {
                out.push(8);
                put_bytes(old, out);
                put_bytes(new, out);
            }
            Op::Rows(view, rows) => {
                out.push(9);
                view.put(out);
                rows.put(out);
            }
            Op::Holds => out.push(10),
            Op::Late => out.push(23),
            Op::Commit(others) => {
                out.push(11);
                others.len().put(out);
                others.iter().for_each(|b| b.put(out));
            }
            Op::LockNewest(key, mode, row) => {
                out.push(12);
                put_bytes(key, out);
                mode.put(out);
                put_some(row.map(|r| r.key), out);
                if let Some(r) = row {
                    r.view.put(out);
                    r.lock.put(out);
                }
            }
            Op::Tail(start, end, keys) => {
                out.push(13);
                put_bound(*start, out);
                put_bound(*end, out);
                keys.put(out);
            }
            Op::Reads(view, keys) => {
                out.push(14);
                view.put(out);
                keys.len().put(out);
                keys.iter().for_each(|k| put_bytes(k, out));
            }
            Op::Weigh(start, end) => {
                out.push(15);
                put_bound(*start, out);
                put_bound(*end, out);
            }
            Op::LockRows(view, rows, held, want) => {
                out.push(17);
                view.put(out);
                rows.put(out);
                held.put(out);
                want.put(out);
            }
            Op::Size(start, end) => {
                out.push(19);
                put_bound(*start, out);
                put_bound(*end, out);
            }
            Op::Few(view, ranges) => {
                out.push(16);
                view.put(out);
                ranges.len().put(out);
                for r in ranges.iter() {
                    put_bytes(&r.start, out);
                    put_some(r.end.as_deref(), out);
                }
            }
            Op::Fragment(p) => {
                out.push(22);
                p.id.put(out);
                p.view.put(out);
                put_some(p.code, out);
            }
            Op::Refer(view, key, heap) => {
                out.push(18);
                view.put(out);
                put_bytes(key, out);
                heap.put(out);
            }
        }
    }

    fn take(b: &mut &'a [u8]) -> Option<Self> {
        Some(match u8::take(b)? {
            0 => Op::Read(Wire::take(b)?, take_key(b)?),
            1 => Op::Latest(take_key(b)?),
            2 => Op::Wrote(take_key(b)?),
            3 => Op::Scan(ScanOf {
                scan: Wire::take(b)?,
                view: Wire::take(b)?,
                start: take_bound(b)?,
                end: take_bound(b)?,
                after: take_some(b)?,
            }),
            4 => Op::LockObject(take_key(b)?, Wire::take(b)?),
            5 => Op::LockCurrent(Wire::take(b)?, take_key(b)?, Wire::take(b)?),
            6 => Op::Insert(take_key(b)?, take_bytes(b)?),
            7 => Op::Write(take_key(b)?, take_some(b)?),
            // An empty key stands for another partition.
            8 => Op::Moved(take_key(b)?, take_key_or_none(b)?),
            9 => Op::Rows(Wire::take(b)?, Rows::take(b)?),
            10 => Op::Holds,
            11 => Op::Commit(Cow::Owned(Wire::take(b)?)),
            12 => {
                let (key, mode, row) = (take_key(b)?, Wire::take(b)?, take_some(b)?);
                let row = match row {
                    Some(key) => Some(Sought {
                        key,
                        view: Wire::take(b)?,
                        lock: Wire::take(b)?,
                    }),
                    None => None,
                };
                Op::LockNewest(key, mode, row)
            }
            13 => Op::Tail(take_bound(b)?, take_bound(b)?, Wire::take(b)?),
            14 => {
                let (view, n) = (Wire::take(b)?, usize::take(b)?);
                let keys = (0..n).map(|_| take_key(b)).collect::<Option<Vec<_>>>()?;
                Op::Reads(view, Cow::Owned(keys))
            }
            15 => Op::Weigh(take_bound(b)?, take_bound(b)?),
            16 => {
                let (view, n) = (Wire::take(b)?, usize::take(b)?);
                let mut range = || {
                    Some(KeyRange {
                        start: take_key(b)?.to_vec(),
                        end: take_some(b)?.map(<[u8]>::to_vec),
                    })
                };
                let ranges = (0..n).map(|_| range()).collect::<Option<Vec<_>>>()?;
                Op::Few(view, Cow::Owned(ranges))
            }
            17 => {
                let (view, rows) = (Wire::take(b)?, Rows::take(b)?);
                Op::LockRows(view, rows, Wire::take(b)?, Wire::take(b)?)
            }
            18 => Op::Refer(Wire::take(b)?, take_key(b)?, Wire::take(b)?),
            19 => Op::Size(take_bound(b)?, take_bound(b)?),
            20 => Op::LockAside(take_key(b)?, Wire::take(b)?),
            21 => Op::TryLock(take_key(b)?, Wire::take(b)?),
            22 => Op::Fragment(Piece {
                id: Wire::take(b)?,
                view: Wire::take(b)?,
                code: take_some(b)?,
            }),
            23 => Op::Late,
            _ => return None,
        })
    }
}

/// What the part answers: the operation's number, what is known of what the part holds, and how it
/// went, with the answer behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Head {
    pub(crate) n: u64,
    /// What it has to be committed; none if that is to be asked.
    pub(crate) holds: Option<Stake>,
    pub(crate) failed: Option<StoreError>,
}

wire_struct! {
    Head { n, holds, failed }
}

#[cfg(test)]
#[path = "said_tests.rs"]
mod tests;
