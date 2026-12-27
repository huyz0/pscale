//! Many operations on rows of another node's group, a message at a time.

use pscale_txn::{RowOp, RowOps, TxnError, View, fits};

use super::At;
use crate::StoreError;
use crate::part::said::{Op, Rows};
use crate::part::{Across, Part};

/// How many row operations go to another node at once, and about how many bytes of them.
pub(super) const ROWS_AT_ONCE: usize = 1_024;
const BYTES_AT_ONCE: usize = 256 << 10;

/// How many go first behind one that had to be asked for alone.
pub(super) const ROWS_AFTER_STOP: usize = 32;

impl At<'_> {
    pub(super) async fn run_there(
        (a, part): (&Across, &Part),
        view: View,
        ops: &RowOps,
        mut from: usize,
    ) -> (usize, Result<(), StoreError>) {
        let (now, view) = (a.state().now, view.into());
        let p = match part {
            Part::Here(p) => {
                if let Err(e) = p.follow(now).await {
                    return (from, Err(e));
                }
                return p.run_rows((now, view), ops, from).await;
            }
            Part::There(p) => p,
        };
        if from == 0 && a.is_sure(view, ops) && some_of(ops, 0, ROWS_AT_ONCE) == ops.len() {
            p.post((now, view), Rows::Of(ops, 0..ops.len()));
            return (ops.len(), Ok(()));
        }
        // After a stop there may soon be another, and what lies behind it is sent in vain.
        let mut most = if from == 0 {
            ROWS_AT_ONCE
        } else {
            ROWS_AFTER_STOP
        };
        while from < ops.len() {
            let to = some_of(ops, from, most);
            most = ROWS_AT_ONCE.min(most * 4);
            if to == from {
                return (from, Err(TxnError::RowTooLarge.into()));
            }
            let op = Op::Rows(view, Rows::Of(ops, from..to));
            let (done, failed) = match p.ask::<(usize, Option<StoreError>)>(now, op).await {
                Ok(r) => r,
                Err(e) => return (from, Err(e)),
            };
            from = to.min(from + done);
            if let Some(e) = failed {
                return (from, Err(e));
            }
            if from < to {
                break;
            }
        }
        (from, Ok(()))
    }
}

/// Up to where the operations of `ops` from `from` on go in one message, `most` of them: before one
/// that is too large.
pub(super) fn some_of(ops: &RowOps, from: usize, most: usize) -> usize {
    let mut bytes = 0;
    let mut to = from;
    while to < ops.len().min(from + most) && bytes < BYTES_AT_ONCE {
        let (key, value) = match ops.get(to) {
            RowOp::Insert(k, v) | RowOp::Put(k, v) | RowOp::Fresh(k, v) | RowOp::Take(k, v) => {
                (k, Some(v))
            }
            // A new key is no longer than the one of the row's insert.
            RowOp::Lock(k, _)
            | RowOp::Object(k, _)
            | RowOp::Seen(k)
            | RowOp::Delete(k)
            | RowOp::Moved(k, _)
            | RowOp::Refer(k, _)
            | RowOp::There(k) => (k, None),
        };
        if !fits(key, value) {
            break;
        }
        bytes += key.len() + value.map_or(0, <[u8]>::len);
        to += 1;
    }
    to
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many of 2,000 rows of `len` bytes, under keys of eight, go in the first message.
    fn first(len: usize) -> usize {
        let mut ops = RowOps::default();
        for i in 0..2_000_u64 {
            ops.push(RowOp::Put(&i.to_be_bytes(), &vec![1; len]));
        }
        some_of(&ops, 0, ROWS_AT_ONCE)
    }

    #[test]
    fn a_message_has_so_many_rows_or_bytes_of_them() {
        assert_eq!(first(10), ROWS_AT_ONCE);
        // The one that reaches the bound is the last.
        assert_eq!(first(1_016), BYTES_AT_ONCE / 1_024);
        assert_eq!(first(1_015), BYTES_AT_ONCE / 1_023 + 1);
        assert_eq!(first(BYTES_AT_ONCE), 1);
    }
}
