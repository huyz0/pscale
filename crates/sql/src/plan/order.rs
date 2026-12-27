//! Rows in the order an index has them: `ORDER BY` over a scan that already gives it needs no
//! sort, and `LIMIT`, `min` and `max` then read the first rows only, as Postgres's pathkeys and
//! `preprocess_minmax_aggregates` make them.

use pscale_exec::expr::{AggExpr, AggFunc, Expr as X};
use pscale_exec::plan::{IndexRef, PhysicalPlan as P, SortKey, TableRef};
use pscale_exec::types::Datum;

use super::paths::{Indexes, column};
use super::scans::scan_path;

/// With more rows than this to give, `LIMIT` does not make up for reading each row by its key.
pub(super) const FEW: i64 = 10_000;

/// The order that a scan is to give its rows in.
#[derive(Debug)]
pub(super) struct Want<T = usize> {
    /// Columns, one at least.
    keys: Vec<Key<T>>,
    /// Only the first rows are read.
    pub(super) few: bool,
    /// Rows with a null in the first column are not to be given.
    pub(super) values: bool,
}

#[derive(Clone, Copy, Debug)]
struct Key<T> {
    of: T,
    descending: bool,
    nulls_first: bool,
}

/// How an index gives an order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Walk {
    pub(super) backward: bool,
}

/// What the conditions of a scan say of its columns.
pub(super) struct Known<'a> {
    pub(super) table: &'a TableRef,
    /// It has one value in all rows.
    pub(super) one_value: &'a dyn Fn(usize) -> bool,
    /// It is null in none.
    pub(super) no_null: &'a dyn Fn(usize) -> bool,
}

impl Want {
    /// The column that comes first.
    pub(super) fn first(&self) -> usize {
        self.keys[0].of
    }

    /// How `index` gives this order, if it does. Its entries are in the order of its columns, each
    /// with its nulls last, and then of the primary key's.
    pub(super) fn walk(&self, index: &IndexRef, known: &Known<'_>) -> Option<Walk> {
        let by_key = &known.table.primary_key;
        // An entry of a unique index does not always end with the key.
        let rest = if index.unique { &[][..] } else { by_key };
        let mut seen = Vec::new();
        let mut entry = (index.columns.iter().chain(rest)).filter(|c| {
            let new = !(known.one_value)(**c) && !seen.contains(*c);
            seen.push(**c);
            new
        });
        let mut done = Vec::new();
        let mut way = None;
        for k in &self.keys {
            if done.contains(&k.of) || (known.one_value)(k.of) {
                continue;
            }
            let one_row = |c: &usize| done.contains(c) || (known.one_value)(*c);
            match entry.next() {
                Some(c) if *c == k.of => {}
                // No two rows are alike in the columns so far.
                None if !by_key.is_empty() && by_key.iter().all(one_row) => break,
                _ => return None,
            }
            let nullable = known.table.columns.get(k.of)?.nullable;
            let nulls = nullable && !self.values && !(known.no_null)(k.of);
            if *way.get_or_insert(k.descending) != k.descending
                || nulls && k.nulls_first != k.descending
            {
                return None;
            }
            done.push(k.of);
        }
        Some(Walk {
            backward: way.unwrap_or(false),
        })
    }
}

/// `p`, a sort of a table's rows or the first or last value of a column, over a scan that gives the
/// rows in order, if one does.
pub(super) fn ordered(p: &P, indexes: &Indexes) -> Option<P> {
    match p {
        P::Limit {
            input,
            limit,
            offset,
        } => {
            let few = is_few(limit.as_ref(), offset.as_ref());
            Some(P::Limit {
                input: Box::new(first_rows_of(input, few, indexes)?),
                limit: limit.clone(),
                offset: offset.clone(),
            })
        }
        P::Sort { input, keys } => in_order(input, keys, false, indexes),
        P::HashAggregate {
            input,
            group_by,
            aggs,
        } => match &aggs[..] {
            [(a, _)] if group_by.is_empty() => Some(P::HashAggregate {
                input: Box::new(first_value(input, a, indexes)?),
                group_by: Vec::new(),
                aggs: aggs.clone(),
            }),
            _ => None,
        },
        _ => None,
    }
}

/// The sort below a `LIMIT` in order, with the locks between them.
fn first_rows_of(p: &P, few: bool, indexes: &Indexes) -> Option<P> {
    match p {
        P::Sort { input, keys } => in_order(input, keys, few, indexes),
        P::Project { input, exprs } if matches!(**input, P::LockRows { .. }) => Some(P::Project {
            input: Box::new(first_rows_of(input, few, indexes)?),
            exprs: exprs.clone(),
        }),
        P::LockRows {
            input,
            locks,
            again,
        } => Some(P::LockRows {
            input: Box::new(first_rows_of(input, few, indexes)?),
            locks: locks.clone(),
            again: again.clone(),
        }),
        _ => None,
    }
}

/// `p` without the sort on top of it if its rows come in that order from a sort below, as those of
/// window functions do in the order of the last.
pub(super) fn sorted_below(p: P) -> P {
    match p {
        P::Sort { input, keys } if sorted(&input, keys.clone()) => *input,
        p => p,
    }
}

/// Whether the rows of `p` come sorted by `keys`.
fn sorted(p: &P, mut keys: Vec<SortKey>) -> bool {
    match p {
        P::Filter { input, .. } | P::Limit { input, .. } => sorted(input, keys),
        P::Project { input, exprs } => {
            let below = keys.iter_mut().all(|k| match &k.expr {
                X::Column(i) => {
                    k.expr = exprs[*i].0.clone();
                    true
                }
                _ => false,
            });
            below && sorted(input, keys)
        }
        P::Window { input, .. } => {
            let own = |k: &SortKey| matches!(k.expr, X::Column(i) if i < width(input));
            keys.iter().all(own) && sorted(input, keys)
        }
        P::Sort { keys: by, .. } => by.starts_with(&keys),
        _ => false,
    }
}

/// How many columns `p` gives, a plan that [`sorted`] looks through.
fn width(p: &P) -> usize {
    p.schema().map_or(0, |s| s.len())
}

/// `p`, the first rows of a sorted `UNION ALL`, with only the first rows of each member that an
/// index gives in that order (`generate_orderedappend_paths`).
pub(super) fn members_first(mut p: P, indexes: &Indexes) -> P {
    let P::Limit {
        input,
        limit: Some(limit),
        offset,
    } = &mut p
    else {
        return p;
    };
    let P::Sort { input, keys } = &mut **input else {
        return p;
    };
    let (P::Append { inputs, .. }, Some(rows)) = (&mut **input, first_rows(limit, offset)) else {
        return p;
    };
    let few = is_few(Some(&rows), None);
    for i in inputs {
        if let Some(first) = in_order(i, keys, few, indexes) {
            *i = P::Limit {
                input: Box::new(first),
                limit: Some(rows.clone()),
                offset: None,
            };
        }
    }
    p
}

/// How many rows are read to skip `offset` and give `limit`, where that is known.
fn first_rows(limit: &X, offset: &Option<X>) -> Option<X> {
    let count = |e: &X| match e {
        X::Literal {
            value: Datum::Int8(n @ 0..),
            ..
        } => Some(*n),
        _ => None,
    };
    match offset {
        None => (!limit.is_volatile()).then(|| limit.clone()),
        Some(o) => {
            let rows = count(limit)?.checked_add(count(o)?)?;
            Some(X::lit(Datum::Int8(rows)))
        }
    }
}

/// Whether a limit leaves a few rows, as far as is known.
pub(super) fn is_few(limit: Option<&X>, offset: Option<&X>) -> bool {
    let count = |e: Option<&X>, none: i64| match e {
        None => none,
        Some(X::Literal {
            value: Datum::Int8(n),
            ..
        }) => *n,
        Some(X::Literal { .. }) => none,
        Some(_) => 0,
    };
    count(limit, i64::MAX).saturating_add(count(offset, 0)) <= FEW
}

/// `input` over a scan in the order of `keys`.
fn in_order(input: &P, keys: &[SortKey], few: bool, indexes: &Indexes) -> Option<P> {
    let wanted = |k: &SortKey| Key {
        of: k.expr.clone(),
        descending: k.descending,
        nulls_first: k.nulls_first,
    };
    let want = Want {
        keys: keys.iter().map(wanted).collect(),
        few,
        values: false,
    };
    over(input, want, indexes)
}

/// The row of `input` that `min` or `max` of a column takes its value from.
fn first_value(input: &P, a: &AggExpr, indexes: &Indexes) -> Option<P> {
    let descending = match a.func {
        AggFunc::Min => false,
        AggFunc::Max => true,
        _ => return None,
    };
    let arg = a.arg.as_ref().filter(|_| a.filter.is_none())?;
    let want = Want {
        keys: vec![Key {
            of: arg.clone(),
            descending,
            nulls_first: descending,
        }],
        few: true,
        values: true,
    };
    Some(P::Limit {
        input: Box::new(over(input, want, indexes)?),
        limit: Some(X::lit(Datum::Int8(1))),
        offset: None,
    })
}

/// `p` with its scan in the order wanted of its rows, if an index of the table has it.
fn over(p: &P, mut want: Want<X>, indexes: &Indexes) -> Option<P> {
    match p {
        // The first or last value alone is read of rows that nobody counts, and Postgres makes all
        // of those that call a volatile function.
        _ if want.values && calls_volatile(p) => None,
        P::Project { input, exprs } => {
            let want = want.of(|i| Some(exprs.get(i)?.0.clone()))?;
            Some(P::Project {
                input: Box::new(over(input, want, indexes)?),
                exprs: exprs.clone(),
            })
        }
        P::Filter { input, predicate } => {
            // Of how many rows it keeps few, nobody knows.
            want.few = false;
            Some(P::Filter {
                input: Box::new(over(input, want, indexes)?),
                predicate: predicate.clone(),
            })
        }
        P::SeqScan {
            table, projection, ..
        } => {
            let want = want.of(|i| projection.get(i).map(|&c| X::Column(c)))?;
            let key = |k: &Key<X>| {
                Some(Key {
                    of: column(&k.of, &table.columns)?,
                    descending: k.descending,
                    nulls_first: k.nulls_first,
                })
            };
            let want = Want {
                keys: want.keys.iter().map(key).collect::<Option<_>>()?,
                few: want.few,
                values: want.values,
            };
            let (scan, done) = scan_path(p.clone(), indexes, Some(&want));
            done.then_some(scan)
        }
        _ => None,
    }
}

/// Whether `p` itself, not what is below it, calls a volatile function for its rows.
pub(super) fn calls_volatile(p: &P) -> bool {
    match p {
        P::Project { exprs, .. } => exprs.iter().any(|(e, _)| e.is_volatile()),
        P::Filter { predicate, .. } => predicate.is_volatile(),
        P::SeqScan { filter, .. } => filter.as_ref().is_some_and(X::is_volatile),
        _ => false,
    }
}

impl Want<X> {
    /// The same order, over the rows whose expressions `of` gives.
    fn of(mut self, of: impl Fn(usize) -> Option<X>) -> Option<Self> {
        for k in &mut self.keys {
            k.of = match &k.of {
                X::Column(i) => of(*i)?,
                X::Cast { arg, to } => match **arg {
                    X::Column(i) => of(i)?.cast(*to),
                    _ => return None,
                },
                _ => return None,
            };
        }
        Some(self)
    }
}
