//! Errors where Postgres raises them. Postgres runs a filter or select
//! list row by row and stops pulling once a `LIMIT` is met, so a row past
//! that point never raises. A batch evaluates many rows at once; when it
//! fails, the operator hands out the rows before the first failing one
//! and raises that row's error only if it is asked for more.

use crate::batch::Sel;
use crate::error::{ExecError, Result, SqlState};

/// What stopped a batch after the rows that evaluate.
pub(super) enum Stop {
    /// The next row fails on its own, with this error.
    Row(ExecError),
    /// The next row evaluates on its own: the rows are too large for the
    /// query's memory only together, which failed with this error.
    Memory(ExecError),
}

impl Stop {
    /// The error, for an operator that does not go on with fewer rows.
    pub(super) fn into_error(self) -> ExecError {
        match self {
            Stop::Row(e) | Stop::Memory(e) => e,
        }
    }
}

/// After evaluating over `sel` failed with `err`: the rows of `sel` before
/// the first row that cannot be added to them, in order, and why.
/// `try_rows` evaluates over a selection; errors are raised only for the
/// rows selected, so a prefix fails exactly when it holds a failing row or
/// is too large, and a binary search over prefixes finds the first.
pub(super) fn first_failure(
    sel: Sel<'_>,
    err: ExecError,
    mut try_rows: impl FnMut(Sel<'_>) -> Result<()>,
) -> (Vec<u32>, Stop) {
    let mut rows = Vec::with_capacity(sel.len());
    sel.for_each(|i| rows.push(i as u32));
    // Prefix `lo` evaluates; prefix `hi` fails.
    let (mut lo, mut hi) = (0, rows.len());
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        match try_rows(Sel::Some(&rows[..mid])) {
            Ok(()) => lo = mid,
            Err(_) => hi = mid,
        }
    }
    let stop = match hi {
        0 => Stop::Row(err),
        _ => match try_rows(Sel::Some(&rows[hi - 1..hi])) {
            Err(own) => Stop::Row(own),
            // Errors are raised only for the rows selected (AC-63), so the
            // row that ends the failing prefix fails on its own, unless
            // memory is what failed.
            Ok(()) => Stop::Memory(ExecError::new(
                SqlState::OutOfMemory,
                "out of memory: a batch does not fit in the query's budget",
            )),
        },
    };
    rows.truncate(hi.saturating_sub(1));
    (rows, stop)
}
