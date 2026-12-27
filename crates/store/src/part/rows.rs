//! How a statement's row operations travel to a part on another node.

use std::ops::Range;

use pscale_txn::wire::{Wire, put_bytes, take_bytes};
use pscale_txn::{RowOp, RowOps};

use super::said::{take_key, take_key_or_none};

/// Some of a statement's row operations.
#[derive(Debug)]
pub(crate) enum Rows<'a> {
    /// Of all that the statement has, those from one up to another.
    Of(&'a RowOps, Range<usize>),
    /// As they came.
    Sent(RowOps),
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
            RowOp::Moved(old, new) => ours(old) && (new.is_empty() || ours(new)),
            op => ours(op.key()),
        })
    }

    /// Whether they are nothing but locks of rows.
    pub(super) fn are_locks(&self) -> bool {
        let ops = self.ops();
        (0..ops.len()).all(|i| matches!(ops.get(i), RowOp::Lock(..)))
    }

    pub(super) fn put(&self, out: &mut Vec<u8>) {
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
                RowOp::Seen(k) => (7, k),
                RowOp::Refer(k, _) => (8, k),
                RowOp::There(k) => (9, k),
                RowOp::Take(k, _) => (10, k),
            };
            out.push(kind);
            put_bytes(key, out);
            match ops.get(i) {
                RowOp::Lock(_, mode) | RowOp::Object(_, mode) => mode.put(out),
                RowOp::Insert(_, v)
                | RowOp::Put(_, v)
                | RowOp::Moved(_, v)
                | RowOp::Fresh(_, v)
                | RowOp::Take(_, v) => put_bytes(v, out),
                RowOp::Refer(_, heap) => heap.put(out),
                RowOp::Delete(_) | RowOp::Seen(_) | RowOp::There(_) => {}
            }
        }
    }

    pub(super) fn take(b: &mut &[u8]) -> Option<Self> {
        let mut ops = RowOps::default();
        for _ in 0..usize::take(b)? {
            let (kind, key) = (u8::take(b)?, take_key(b)?);
            ops.push(match kind {
                0 => RowOp::Lock(key, Wire::take(b)?),
                1 => RowOp::Object(key, Wire::take(b)?),
                2 => RowOp::Insert(key, take_bytes(b)?),
                3 => RowOp::Put(key, take_bytes(b)?),
                4 => RowOp::Delete(key),
                5 => RowOp::Moved(key, take_key_or_none(b)?),
                6 => RowOp::Fresh(key, take_bytes(b)?),
                7 => RowOp::Seen(key),
                8 => RowOp::Refer(key, Wire::take(b)?),
                9 => RowOp::There(key),
                10 => RowOp::Take(key, take_bytes(b)?),
                _ => return None,
            });
        }
        Some(Rows::Sent(ops))
    }
}
