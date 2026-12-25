//! Tables that a join may read by key: a side that is a scan of a whole table with an index on the
//! join's columns. The executor reads it so once it finds that the other side has few rows; how
//! many it has is not known here.

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{IndexRef, JoinKind, PhysicalPlan as P};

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
        if matches!(kind, JoinKind::Inner | JoinKind::Semi) {
            mark(
                left,
                keys.iter().map(|k| column(&k.0)).collect(),
                (indexes, only),
            );
        }
        // `NOT IN` asks for more of its right side: whether it has a row, and a null.
        if *kind == JoinKind::NotIn {
            return p;
        }
        mark(
            right,
            keys.iter().map(|k| column(&k.1)).collect(),
            (indexes, only),
        );
    }
    p
}

/// Marks the scan below `p` that `columns`, output columns of `p`, come from.
fn mark(p: &mut P, columns: Vec<Option<usize>>, (indexes, only): (&Indexes, bool)) {
    match p {
        // Each row calls it, whether it is wanted or not.
        _ if calls_volatile(p) => {}
        P::Filter { input, .. } | P::Matching { input, .. } => {
            mark(input, columns, (indexes, only));
        }
        P::Project { input, exprs } => {
            let below = |c: Option<usize>| match exprs.get(c?) {
                Some((X::Column(i), _)) => Some(*i),
                _ => None,
            };
            mark(
                input,
                columns.into_iter().map(below).collect(),
                (indexes, only),
            );
        }
        P::HashJoin { left, .. } => {
            let Ok(width) = left.schema().map(|s| s.len()) else {
                return;
            };
            let ours = |c: Option<usize>| c.filter(|c| *c < width);
            mark(
                left,
                columns.into_iter().map(ours).collect(),
                (indexes, only),
            );
        }
        P::SeqScan {
            table, projection, ..
        } => {
            let of = |c: Option<usize>| projection.get(c?).copied();
            let columns: Vec<_> = columns.into_iter().filter_map(of).collect();
            let depth = |i: &IndexRef| i.columns.iter().take_while(|c| columns.contains(c)).count();
            let whole = |i: &IndexRef| i.unique && depth(i) == i.columns.len();
            let choices = indexes.get(&table.id).into_iter().flatten();
            // The first of the best.
            let best = choices.rev().max_by_key(|i| (whole(i), depth(i)));
            if let Some(index) = best.filter(|i| depth(i) > 0) {
                let one = whole(index);
                let index = index.clone();
                let input = Box::new(std::mem::replace(
                    p,
                    P::Values {
                        schema: Vec::new(),
                        rows: Vec::new(),
                    },
                ));
                *p = P::Keyed {
                    input,
                    index,
                    one,
                    only,
                };
            }
        }
        _ => {}
    }
}
