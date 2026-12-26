//! Tables that a join may read by key: a side that is a scan of a whole table, or of the rows with some
//! values in an index's first columns, with an index on the join's columns, or on those and the join's. The executor reads it so once it finds that the other side has few rows; how
//! many it has is not known here.

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{IndexRef, JoinKind, KeyBound, PhysicalPlan as P};

use super::order::calls_volatile;
use super::paths::Indexes;

/// `p`, if a hash join, with the scans of its sides that an index on its keys serves marked, to be
/// read by it `only` or not.
pub(super) fn keyed(mut p: P, indexes: &Indexes, only: bool) -> P {
    if let P::HashJoin {
        left,
        right,
        kind,
        keys,
        ..
    } = &mut p
    {
        let column = |e: &X| match e {
            X::Column(c) => Some(*c),
            _ => None,
        };
        let how = |ranges| How {
            indexes,
            only,
            ranges,
        };
        let mut asked = false;
        if matches!(kind, JoinKind::Inner | JoinKind::Semi) {
            asked = mark(left, keys.iter().map(|k| column(&k.0)).collect(), how(true));
        }
        // `NOT IN` asks for more of its right side: whether it has a row, and a null. A
        // full join gives all of its rows.
        if matches!(kind, JoinKind::NotIn | JoinKind::Full) {
            return p;
        }
        // The right side is the one with fewer rows, as far as is known. If the left may be asked for
        // its keys, it is read first unless it too finds rows by keys.
        let ranges = !(asked && *kind == JoinKind::Inner);
        mark(
            right,
            keys.iter().map(|k| column(&k.1)).collect(),
            how(ranges),
        );
    }
    p
}

/// What may be marked.
#[derive(Clone, Copy)]
struct How<'a> {
    indexes: &'a Indexes,
    only: bool,
    /// Scans of a range too.
    ranges: bool,
}

/// Marks the scan below `p` that `columns`, output columns of `p`, come from. Whether it did.
fn mark(p: &mut P, columns: Vec<Option<usize>>, how: How<'_>) -> bool {
    match p {
        // Each row calls it, whether it is wanted or not.
        _ if calls_volatile(p) => false,
        P::Filter { input, .. } | P::Matching { input, .. } => mark(input, columns, how),
        P::Project { input, exprs } => {
            let below = |c: Option<usize>| match exprs.get(c?) {
                Some((X::Column(i), _)) => Some(*i),
                _ => None,
            };
            mark(input, columns.into_iter().map(below).collect(), how)
        }
        P::HashJoin { left, .. } => {
            let Ok(width) = left.schema().map(|s| s.len()) else {
                return false;
            };
            let ours = |c: Option<usize>| c.filter(|c| *c < width);
            mark(left, columns.into_iter().map(ours).collect(), how)
        }
        P::SeqScan {
            table, projection, ..
        } => {
            let of = |c: Option<usize>| projection.get(c?).copied();
            let columns: Vec<_> = columns.into_iter().filter_map(of).collect();
            let choice = best(how.indexes.get(&table.id), &columns, &[]);
            found_by(p, choice, 0, how.only)
        }
        // The rows of a key are fewer than those that the range has beside them.
        P::IndexScan {
            table,
            index,
            lo,
            hi,
            backward: false,
            ordered: false,
            projection,
            ..
        } if how.ranges => {
            let n = pinned(lo.as_ref(), hi.as_ref());
            let pins = &index.columns[..n];
            let of = |c: Option<usize>| projection.get(c?).copied();
            let columns: Vec<_> = columns.into_iter().filter_map(of).collect();
            let choice = best(how.indexes.get(&table.id), &columns, pins);
            found_by(p, choice.filter(|_| n > 0), n, how.only)
        }
        _ => false,
    }
}

/// The index that finds the fewest rows by `columns`, which a join has values for, beside the `pins`, which
/// the scan has; whether that is one row at most. It has to ask for all of these, or find one row.
fn best(
    indexes: Option<&Vec<IndexRef>>,
    columns: &[usize],
    pins: &[usize],
) -> Option<(IndexRef, bool)> {
    let used = |i: &IndexRef| {
        let known = |c: &&usize| columns.contains(c) || pins.contains(c);
        i.columns.iter().take_while(known).count()
    };
    let whole = |i: &IndexRef| i.unique && used(i) == i.columns.len();
    let serves = |i: &&IndexRef| {
        let of = &i.columns[..used(i)];
        of.iter().any(|c| !pins.contains(c)) && (whole(i) || pins.iter().all(|p| of.contains(p)))
    };
    let choices = indexes.into_iter().flatten().filter(serves);
    // The first of the best.
    let best = choices.rev().max_by_key(|i| (whole(i), used(i)))?;
    Some((best.clone(), whole(best)))
}

/// How many of its first columns a range of an index from `lo` to `hi` has a value for, if it tests nothing
/// else.
fn pinned(lo: Option<&KeyBound>, hi: Option<&KeyBound>) -> usize {
    match (lo, hi) {
        (Some(lo), Some(hi)) if lo.inclusive && hi.inclusive && lo.values == hi.values => {
            lo.values.len()
        }
        _ => 0,
    }
}

/// Marks the scan `p`, whose range has values for the first `pins` columns, if there is a choice.
fn found_by(p: &mut P, choice: Option<(IndexRef, bool)>, pins: usize, only: bool) -> bool {
    let Some((index, one)) = choice else {
        return false;
    };
    let none = P::Values {
        schema: Vec::new(),
        rows: Vec::new(),
    };
    let input = Box::new(std::mem::replace(p, none));
    *p = P::Keyed {
        input,
        pins,
        index,
        one,
        only,
    };
    true
}
