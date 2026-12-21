//! Errors where Postgres raises them. Postgres runs a filter or select
//! list row by row and stops pulling once a `LIMIT` is met, so a row past
//! that point never raises. A batch evaluates many rows at once; when it
//! fails, the operator hands out the rows before the first failing one
//! and raises that row's error only if it is asked for more.

use crate::batch::Sel;
use crate::error::{ExecError, Result};

/// After evaluating over `sel` failed with `err`: the rows of `sel` before
/// the first row that fails on its own, in order, and that row's error.
/// `try_rows` evaluates over a selection; errors are raised only for the
/// rows selected, so a prefix fails exactly when it holds a failing row,
/// and a binary search over prefixes finds the first.
pub(super) fn first_failure(
    sel: Sel<'_>,
    err: ExecError,
    mut try_rows: impl FnMut(Sel<'_>) -> Result<()>,
) -> (Vec<u32>, ExecError) {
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
    let err = match hi {
        0 => err,
        _ => {
            let own = try_rows(Sel::Some(&rows[hi - 1..hi])).err();
            // Errors are raised only for the rows selected (AC-63), so the
            // row that ends the failing prefix fails on its own.
            debug_assert!(
                own.is_some(),
                "row {} fails only beside others",
                rows[hi - 1]
            );
            own.unwrap_or(err)
        }
    };
    rows.truncate(hi.saturating_sub(1));
    (rows, err)
}
