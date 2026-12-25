//! The rows nearest to a value by a search index: `ORDER BY` the distance of a vector column from
//! a fixed value under a `LIMIT`, which is what pgvector's `hnsw` and `ivfflat` indexes serve, or
//! what a text gets for some words, for a `bm25` index.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use pscale_exec::expr::{BinaryOp, Expr as X, UnaryOp};
use pscale_exec::plan::{Beside, Measure, NearRef, PhysicalPlan as P, SortKey};
use pscale_exec::types::{Datum, SqlType};

use super::beside;
use super::order::{calls_volatile, is_few};
use super::paths::{column, fixed};
use crate::catalog::TableDef;
use crate::search::{Holds, Metric};

/// The search indexes that order rows of each table that the plan scans, by table id.
pub(crate) type Near = BTreeMap<u64, Vec<NearRef>>;

/// Those of `table`.
pub(super) fn of(table: &TableDef) -> Vec<NearRef> {
    let near = table.searches.iter().filter_map(|i| {
        Some(NearRef {
            id: u64::from(i.id),
            name: i.name.clone(),
            column: i.key()?,
            included: i.included().to_vec(),
            measure: match i.holds {
                Holds::Vector(Metric::L2) => Measure::L2,
                Holds::Vector(Metric::InnerProduct) => Measure::InnerProduct,
                Holds::Vector(Metric::Cosine) => Measure::Cosine,
                Holds::Ranked(_) => Measure::Bm25,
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
    let (index, query, below, beside) = distance(rows, expr.clone(), near)?;
    let rest = (index.measure == Measure::Bm25).then(|| others(rows, expr));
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
            beside,
            rest: rest.flatten().map(Box::new),
            below,
        }),
        limit: limit.clone(),
        offset: offset.clone(),
    })
}

/// What reads the table of a sort.
pub(super) fn leaf(p: &P) -> &P {
    p.children().first().map_or(p, |p| leaf(p))
}

/// The rows of `p` that have nothing of what is asked for, whose `key` is zero, and then those where it
/// is null.
fn others(p: &P, key: &X) -> Option<P> {
    let of = |predicate| P::Filter {
        input: Box::new(p.clone()),
        predicate,
    };
    let zero = X::lit(Datum::Float8(0.0));
    Some(P::Append {
        inputs: vec![
            of(key.clone().binary(BinaryOp::Eq, zero)),
            of(key.clone().unary(UnaryOp::IsNull)),
        ],
        schema: p.schema().ok()?,
    })
}

/// The index that orders the table under `p` by `by`, which is over the rows of `p`, the value from
/// which it is the distance, below what the conditions want it, if one says so, and what they want of the
/// columns that the index has beside.
fn distance(p: &P, by: X, near: &Near) -> Option<(NearRef, X, Option<X>, Vec<Beside>)> {
    if calls_volatile(p) {
        return None;
    }
    match p {
        P::Project { input, exprs } => {
            let by = over(by, &|i| Some(exprs.get(i)?.0.clone()))?;
            distance(input, by, near)
        }
        P::SeqScan {
            table,
            projection,
            filter,
        } => {
            let by = over(by, &|i| projection.get(i).map(|&c| X::Column(c)))?;
            let below = filter.as_ref().and_then(|f| below(f, &by));
            let X::Func { func, args } = by else {
                return None;
            };
            let measure = match func.oid() {
                9016 => Measure::L2,
                9018 => Measure::Cosine,
                9036 => Measure::InnerProduct,
                9086 => Measure::Bm25,
                _ => return None,
            };
            let mut args = args.into_iter();
            // A text is ranked by what one index has, and by no other.
            let (column, query, by) = match (args.next()?, args.next()?, args.next()) {
                (text, q, Some(X::Literal { value, .. })) if fixed(&q) => {
                    let Datum::Int8(by) = value else {
                        return None;
                    };
                    (column(&text, &table.columns)?, q, u64::try_from(by).ok())
                }
                (X::Column(c), q, None) | (q, X::Column(c), None) if fixed(&q) => (c, q, None),
                _ => return None,
            };
            let serves = |i: &&NearRef| {
                i.column == column && i.measure == measure && by.is_none_or(|by| i.id == by)
            };
            // The one that can tell most conditions.
            let index = near.get(&table.id)?.iter().filter(serves);
            let told = |i: &NearRef| beside::all(filter.as_ref(), &i.included, &table.columns);
            let index = index.max_by_key(|i| (told(i).len(), Reverse(i.id)))?;
            Some((index.clone(), query, below, told(index)))
        }
        _ => None,
    }
}

/// What a condition that `filter` has wants `key` below, a fixed value.
fn below(filter: &X, key: &X) -> Option<X> {
    let all = match filter {
        X::And(all) => &all[..],
        one => std::slice::from_ref(one),
    };
    all.iter().find_map(|c| {
        let (is, than) = match c {
            X::Binary {
                op: BinaryOp::Lt,
                left,
                right,
            } => (left, right),
            X::Binary {
                op: BinaryOp::Gt,
                left,
                right,
            } => (right, left),
            _ => return None,
        };
        let is_float = matches!(than.ty(&[]), Ok(SqlType::FLOAT8));
        (**is == *key && fixed(than) && is_float).then(|| (**than).clone())
    })
}

/// `by`, a column or a function of columns and fixed values, over the rows whose expressions `of`
/// gives.
fn over(by: X, of: &impl Fn(usize) -> Option<X>) -> Option<X> {
    let one = |e: X| match e {
        X::Column(i) => of(i),
        X::Cast { arg, to } if matches!(*arg, X::Column(_)) => {
            let X::Column(i) = *arg else { return None };
            Some(of(i)?.cast(to))
        }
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
