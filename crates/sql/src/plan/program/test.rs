//! What a scan tests of its rows.

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{KeyPart, PhysicalPlan as P, range_tests};

/// Everything a scan tests of its rows: its filter and what its key or range fixes.
pub(super) fn test_of(scan: &P) -> Option<X> {
    let mut all = Vec::new();
    let filter = match scan {
        P::SeqScan { filter, .. } => filter,
        P::PkGet {
            table, key, filter, ..
        } => {
            let one = |(c, v): (&usize, &X)| KeyPart::One(v.clone()).test(table, *c);
            all.extend(table.primary_key.iter().zip(key).map(one));
            filter
        }
        P::IndexProbe {
            table,
            index,
            key,
            filter,
            ..
        } => {
            for (c, part) in index.columns.iter().zip(key) {
                all.push(part.test(table, *c));
            }
            filter
        }
        P::IndexScan {
            table,
            index,
            lo,
            hi,
            not_null,
            filter,
            ..
        } => {
            all = range_tests((table, index), (lo.as_ref(), hi.as_ref()), *not_null);
            filter
        }
        _ => &None,
    };
    match filter {
        Some(X::And(v)) => all.extend(v.iter().cloned()),
        Some(e) => all.push(e.clone()),
        None => {}
    }
    match all.len() {
        0 => None,
        1 => all.pop(),
        _ => Some(X::And(all)),
    }
}
