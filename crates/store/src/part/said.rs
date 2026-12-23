//! What a transaction's session says to its part on another node, and what that answers. The first
//! message opens the part; then each asks for one operation, or tells of something that needs no
//! answer.

mod keys;

use std::borrow::Cow;
use std::ops::{Bound, Range};

use pscale_clock::Timestamp;
use pscale_sst::KeyRange;
use pscale_txlog::GroupId;
use pscale_txn::wire::{Wire, put_bytes, take_bytes};
use pscale_txn::{Branch, Isolation, LockMode, MAX_GROUPS, RowOp, RowOps, TxnName, View};
use pscale_txn::{wire_enum, wire_struct};

use keys::{put_bound, take_bound, take_key};
pub(crate) use keys::{put_some, take_some};

use crate::txn::Limits;
use crate::{Ended, LOOKUPS, StoreError};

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
    LockObject(&'a [u8], LockMode),
    /// The same, for the commit timestamp of its newest version, and perhaps for a row.
    LockNewest(&'a [u8], LockMode, Option<Sought<'a>>),
    LockCurrent(Point, &'a [u8], LockMode),
    Insert(&'a [u8], &'a [u8]),
    Write(&'a [u8], Option<&'a [u8]>),
    Moved(&'a [u8], &'a [u8]),
    Rows(Point, Rows<'a>),
    /// Where the last keys of a range begin.
    Tail(Bound<&'a [u8]>, Bound<&'a [u8]>, usize),
    /// About how many keys a range has.
    Weigh(Bound<&'a [u8]>, Bound<&'a [u8]>),
    /// Whether it wrote or locked anything.
    Holds,
    /// `COMMIT` with the parts of these groups, and how many writes were posted to each.
    Commit(Cow<'a, [(Branch, u64)]>),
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

/// Some of a statement's row operations.
#[derive(Debug)]
pub(crate) enum Rows<'a> {
    /// Of all that the statement has, those from one up to another.
    Of(&'a RowOps, Range<usize>),
    /// As they came.
    Sent(RowOps),
}

wire_struct! {
    Point { ts, seq }
    Limits { deadlock, lock, session }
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
    }
}

/// The first byte of a message to an open part.
const TELL: u8 = 0;
const ASK: u8 = 1;
const POST: u8 = 2;

/// A message to an open part.
#[derive(Debug)]
pub(crate) enum Message<'a> {
    Tell(Tell),
    /// An operation, its number, and the statement it is for.
    Ask(u64, Point, Op<'a>),
    /// Row operations at a view that cannot but succeed, and that nobody waits for. If one fails, so
    /// does all that follows.
    Post(Point, Point, Rows<'a>),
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
        }
        out
    }

    pub(crate) fn decode(mut b: &'a [u8]) -> Option<Self> {
        let b = &mut b;
        let m = match u8::take(b)? {
            TELL => Message::Tell(Wire::take(b)?),
            ASK => Message::Ask(Wire::take(b)?, Wire::take(b)?, Op::take(b)?),
            POST => Message::Post(Wire::take(b)?, Wire::take(b)?, Rows::take(b)?),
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
            | Op::LockCurrent(_, k, _)
            | Op::Insert(k, _)
            | Op::Write(k, _) => ours(k),
            Op::Reads(_, keys) => keys.len() <= LOOKUPS && keys.iter().all(|k| ours(k)),
            Op::Few(_, ranges) => {
                let of = |r: &KeyRange| ours(&r.start) && r.end.as_ref().is_some_and(|e| ours(e));
                ranges.len() <= LOOKUPS && ranges.iter().all(of)
            }
            Op::LockNewest(k, _, row) => ours(k) && row.is_none_or(|r| ours(r.key)),
            Op::Moved(old, new) => ours(old) && ours(new),
            Op::Tail(start, end, _) | Op::Weigh(start, end) => bound(*start) && bound(*end),
            Op::Scan(s) => bound(s.start) && bound(s.end) && s.after.is_none_or(ours),
            Op::Rows(_, rows) => rows.are_of(db),
            Op::Holds => true,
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
            Op::LockObject(key, mode) => {
                out.push(4);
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
            Op::Few(view, ranges) => {
                out.push(16);
                view.put(out);
                ranges.len().put(out);
                for r in ranges.iter() {
                    put_bytes(&r.start, out);
                    put_some(r.end.as_deref(), out);
                }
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
            8 => Op::Moved(take_key(b)?, take_key(b)?),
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
            _ => return None,
        })
    }
}

impl Rows<'_> {
    pub(crate) fn ops(&self) -> &RowOps {
        match self {
            Rows::Of(ops, _) => ops,
            Rows::Sent(ops) => ops,
        }
    }

    /// Whether they touch nothing but rows of the database `db`.
    pub(crate) fn are_of(&self, db: u64) -> bool {
        let ours = |k: &[u8]| k.starts_with(&db.to_be_bytes());
        let ops = self.ops();
        (0..ops.len()).all(|i| match ops.get(i) {
            RowOp::Moved(old, new) => ours(old) && ours(new),
            op => ours(op.key()),
        })
    }

    fn put(&self, out: &mut Vec<u8>) {
        let (ops, range) = match self {
            Rows::Of(ops, range) => (*ops, range.clone()),
            Rows::Sent(ops) => (ops, 0..ops.len()),
        };
        range.len().put(out);
        for i in range {
            let (kind, key) = match ops.get(i) {
                RowOp::Lock(k, _) => (0, k),
                RowOp::Object(k, _) => (1, k),
                RowOp::Insert(k, _) => (2, k),
                RowOp::Put(k, _) => (3, k),
                RowOp::Delete(k) => (4, k),
                RowOp::Moved(k, _) => (5, k),
                RowOp::Fresh(k, _) => (6, k),
            };
            out.push(kind);
            put_bytes(key, out);
            match ops.get(i) {
                RowOp::Lock(_, mode) | RowOp::Object(_, mode) => mode.put(out),
                RowOp::Insert(_, v)
                | RowOp::Put(_, v)
                | RowOp::Moved(_, v)
                | RowOp::Fresh(_, v) => put_bytes(v, out),
                RowOp::Delete(_) => {}
            }
        }
    }

    fn take(b: &mut &[u8]) -> Option<Self> {
        let mut ops = RowOps::default();
        for _ in 0..usize::take(b)? {
            let (kind, key) = (u8::take(b)?, take_key(b)?);
            ops.push(match kind {
                0 => RowOp::Lock(key, Wire::take(b)?),
                1 => RowOp::Object(key, Wire::take(b)?),
                2 => RowOp::Insert(key, take_bytes(b)?),
                3 => RowOp::Put(key, take_bytes(b)?),
                4 => RowOp::Delete(key),
                5 => RowOp::Moved(key, take_key(b)?),
                6 => RowOp::Fresh(key, take_bytes(b)?),
                _ => return None,
            });
        }
        Some(Rows::Sent(ops))
    }
}

/// What the part answers: the operation's number, what is known of what the part holds, and how it
/// went, with the answer behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Head {
    pub(crate) n: u64,
    /// Whether it wrote or locked anything; none if that is to be asked.
    pub(crate) holds: Option<bool>,
    pub(crate) failed: Option<StoreError>,
}

wire_struct! {
    Head { n, holds, failed }
}

#[cfg(test)]
#[path = "said_tests.rs"]
mod tests;
