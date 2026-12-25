//! The rows nearest to a value by a search index: `ORDER BY` the distance of a vector column from
//! a fixed value under a `LIMIT`, which is what pgvector's `hnsw` and `ivfflat` indexes serve.

use std::collections::BTreeMap;

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{Measure, NearRef, PhysicalPlan as P, SortKey};

use super::order::{calls_volatile, is_few};
use super::paths::fixed;
use crate::catalog::TableDef;
use crate::search::{Holds, Metric};

/// The search indexes over vectors of each table that the plan scans, by table id.
pub(crate) type Near = BTreeMap<u64, Vec<NearRef>>;

/// Those of `table`.
pub(super) fn of(table: &TableDef) -> Vec<NearRef> {
    let near = table.searches.iter().filter_map(|i| {
        Some(NearRef {
            id: u64::from(i.id),
            name: i.name.clone(),
            column: *i.columns.first()?,
            measure: match i.holds {
                Holds::Vector(Metric::L2) => Measure::L2,
                Holds::Vector(Metric::InnerProduct) => Measure::InnerProduct,
                Holds::Vector(Metric::Cosine) => Measure::Cosine,
                Holds::Lexemes(_) => return None,
            },
        })
    });
    near.collect()
}

/// `p`, a sort of a table's rows of which a few are read, by an index that finds the first ones. `path`
/// gives a plan the paths that other indexes allow. None where one of them finds a single row.
pub(super) fn nearest(p: &P, near: &Near, path: impl FnOnce(P) -> P) -> Option<P> {
    let P::Limit {
        input,
        limit,
        offset,
    } = p
    else {
        return None;
    };
    let P::Sort { input: rows, keys } = &**input else {
        return None;
    };
    let [
        SortKey {
            expr,
            descending: false,
            nulls_first: false,
        },
    ] = &keys[..]
    else {
        return None;
    };
    if !is_few(limit.as_ref(), offset.as_ref()) {
        return None;
    }
    let (index, query) = distance(rows, expr.clone(), near)?;
    let path = path((**input).clone());
    let path = match leaf(&path) {
        P::PkGet { .. } => return None,
        P::SeqScan { .. } => None,
        _ => Some(Box::new(path)),
    };
    Some(P::Limit {
        input: Box::new(P::Nearest {
            input: input.clone(),
            path,
            index,
            query,
        }),
        limit: limit.clone(),
        offset: offset.clone(),
    })
}

/// What reads the table of a sort.
pub(super) fn leaf(p: &P) -> &P {
    p.children().first().map_or(p, |p| leaf(p))
}

/// The index that orders the table under `p` by `by`, which is over the rows of `p`, and the value from
/// which it is the distance.
fn distance(p: &P, by: X, near: &Near) -> Option<(NearRef, X)> {
    if calls_volatile(p) {
        return None;
    }
    match p {
        P::Project { input, exprs } => {
            let by = over(by, &|i| Some(exprs.get(i)?.0.clone()))?;
            distance(input, by, near)
        }
        P::SeqScan {
            table, projection, ..
        } => {
            let X::Func { func, args } = over(by, &|i| projection.get(i).map(|&c| X::Column(c)))?
            else {
                return None;
            };
            let measure = match func.oid() {
                9016 => Measure::L2,
                9018 => Measure::Cosine,
                9036 => Measure::InnerProduct,
                _ => return None,
            };
            let (column, query) = match <[X; 2]>::try_from(args).ok()? {
                [X::Column(c), q] | [q, X::Column(c)] if fixed(&q) => (c, q),
                _ => return None,
            };
            let serves = |i: &&NearRef| i.column == column && i.measure == measure;
            // Postgres takes the one that costs least, which of two alike is either.
            let index = near.get(&table.id)?.iter().filter(serves);
            Some((index.min_by_key(|i| i.id)?.clone(), query))
        }
        _ => None,
    }
}

/// `by`, a column or a function of columns and fixed values, over the rows whose expressions `of`
/// gives.
fn over(by: X, of: &impl Fn(usize) -> Option<X>) -> Option<X> {
    let one = |e: X| match e {
        X::Column(i) => of(i),
        e => fixed(&e).then_some(e),
    };
    match by {
        X::Func { func, args } => Some(X::Func {
            func,
            args: args.into_iter().map(one).collect::<Option<_>>()?,
        }),
        X::Column(i) => of(i),
        _ => None,
    }
}
