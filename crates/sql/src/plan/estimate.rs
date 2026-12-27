//! How many rows relations are taken to have, after Postgres's estimates (`selfuncs.c`).

use pscale_exec::sets::{Records, Search, SetFunc};

use super::first::has_one_value;
use crate::catalog::TableDef;
use crate::ir::{ArrayForm, ColId, Expr, JoinKind, Rel, SetCall, Value};
use crate::pgcat::pg;

/// Postgres's defaults where nothing better is known (`selfuncs.h`).
const DEFAULT_ROWS: f64 = 1000.0;
const DEFAULT_EQ_SEL: f64 = 0.005;
const DEFAULT_INEQ_SEL: f64 = 1.0 / 3.0;
const DEFAULT_NUM_DISTINCT: f64 = 200.0;

/// Estimated rows that `s` gives for one row (`generate_series_int4_support`,
/// `array_unnest_support` and `prorows`).
fn set_rows(s: &SetCall) -> f64 {
    let number = |e: &Expr| match e {
        Expr::Const {
            value: Value::Int(v),
            ..
        } => Some(*v as f64),
        _ => None,
    };
    match (s.func, &s.args[..]) {
        (SetFunc::Row, _) => 1.0,
        (SetFunc::Series(_), [from, to, by @ ..]) => {
            let by = by.first().map_or(Some(1.0), number);
            match (number(from), number(to), by) {
                (Some(from), Some(to), Some(by)) if by != 0.0 => {
                    ((to - from) / by + 1.0).floor().max(1.0)
                }
                _ => DEFAULT_ROWS,
            }
        }
        (SetFunc::Unnest, [Expr::Array { form, args, .. }])
            if *form == (ArrayForm::Build { nested: false }) =>
        {
            args.len() as f64
        }
        (SetFunc::Unnest | SetFunc::Search(Search::Lexemes), _) => 10.0,
        (SetFunc::Search(Search::Kinds), _) => 16.0,
        (SetFunc::Members(_), _) | (SetFunc::Records(Records { set: true, .. }), _) => 100.0,
        (SetFunc::Records(_), _) => 1.0,
        _ => DEFAULT_ROWS,
    }
}

/// The rows that `table` is taken to have.
pub(crate) fn rows_of(table: &TableDef) -> f64 {
    table.rows.filter(|n| *n >= 0.0).unwrap_or(DEFAULT_ROWS)
}

/// Estimated rows of `r`.
pub(crate) fn rows(r: &Rel) -> f64 {
    match r {
        Rel::Scan { table, .. } => rows_of(table),
        Rel::Values { rows, .. } => rows.len() as f64,
        Rel::Ranking { .. } => 1.0,
        Rel::Filter { input, pred } => rows(input) * selectivity(pred, input),
        Rel::Project { input, .. } | Rel::Window { input, .. } | Rel::Sort { input, .. } => {
            rows(input)
        }
        Rel::Limit { input, .. } | Rel::LockRows { input, .. } => rows(input),
        Rel::Common(c) => c.rows,
        Rel::Write(w, _) => w.sources()[0].map_or(0.0, rows),
        Rel::With { input, .. } => rows(input),
        Rel::Append { inputs, .. } => inputs.iter().map(rows).sum(),
        Rel::Expand { input, sets, .. } => {
            rows(input) * sets.iter().map(set_rows).fold(1.0, f64::max)
        }
        Rel::Lateral {
            input, rows: each, ..
        } => rows(input) * each.max(1.0),
        Rel::First { input, .. } => rows(input).min(DEFAULT_NUM_DISTINCT),
        Rel::Aggregate { input, groups, .. } => {
            if groups.is_empty() {
                1.0
            } else {
                rows(input).min(DEFAULT_NUM_DISTINCT)
            }
        }
        Rel::Join {
            kind,
            left,
            right,
            on,
        } => {
            let (l, r) = (rows(left), rows(right));
            let sel = on
                .as_ref()
                .map_or(1.0, |e| join_selectivity(e, left, right));
            match kind {
                JoinKind::Inner => l * r * sel,
                JoinKind::Left => (l * r * sel).max(l),
                JoinKind::Right => (l * r * sel).max(r),
                JoinKind::Full => (l * r * sel).max(l + r),
                JoinKind::Semi | JoinKind::Anti => l * 0.5,
            }
        }
    }
}

/// The rows of `r` if its filters keep all, and each row is a group of its own.
pub(super) fn most(r: &Rel) -> f64 {
    match r {
        Rel::Filter { input, .. }
        | Rel::Project { input, .. }
        | Rel::Window { input, .. }
        | Rel::Sort { input, .. }
        | Rel::Limit { input, .. }
        | Rel::LockRows { input, .. }
        | Rel::With { input, .. }
        | Rel::First { input, .. } => most(input),
        Rel::Common(c) => c.most,
        Rel::Expand { input, .. } => rows(r) * most(input) / rows(input).max(f64::MIN_POSITIVE),
        Rel::Lateral { input, rows, .. } => most(input) * rows.max(1.0),
        Rel::Aggregate { input, groups, .. } if !groups.is_empty() => most(input),
        Rel::Append { inputs, .. } => inputs.iter().map(most).sum(),
        Rel::Join {
            kind: JoinKind::Left | JoinKind::Semi | JoinKind::Anti,
            left,
            ..
        } => most(left).max(rows(r)),
        Rel::Join {
            kind: JoinKind::Right,
            right,
            ..
        } => most(right).max(rows(r)),
        _ => rows(r),
    }
}

pub(super) fn is_eq(oid: crate::types::Oid) -> bool {
    let pg = pg();
    pg.op_by_oid
        .get(&oid)
        .is_some_and(|&i| pg.operators[i].name == "=")
}

fn is_ineq(oid: crate::types::Oid) -> bool {
    let pg = pg();
    pg.op_by_oid
        .get(&oid)
        .is_some_and(|&i| matches!(pg.operators[i].name, "<" | "<=" | ">" | ">="))
}

/// Distinct values of column `id` produced by `r`, from statistics where it reads a table.
fn distinct(id: ColId, r: &Rel) -> f64 {
    let mut found = None;
    r.walk(&mut |n| {
        if let Rel::Scan { table, cols } = n
            && let Some(i) = cols.iter().position(|c| *c == id)
        {
            let total = table.rows.filter(|n| *n > 0.0).unwrap_or(DEFAULT_ROWS);
            let s = table.columns[i].stats.as_ref().map(|s| {
                if s.n_distinct < 0.0 {
                    -s.n_distinct * total
                } else {
                    s.n_distinct
                }
            });
            let unique = table.primary_key.as_deref() == Some(&[i][..]);
            found = Some(if unique {
                total
            } else {
                s.unwrap_or(DEFAULT_NUM_DISTINCT)
            });
        }
    });
    found.unwrap_or(DEFAULT_NUM_DISTINCT).max(1.0)
}

/// The fraction of `r`'s rows `pred` keeps.
fn selectivity(pred: &Expr, r: &Rel) -> f64 {
    match pred {
        Expr::And(v) => v.iter().map(|e| selectivity(e, r)).product(),
        Expr::Or(v) => 1.0 - v.iter().map(|e| 1.0 - selectivity(e, r)).product::<f64>(),
        Expr::Not(e) => 1.0 - selectivity(e, r),
        Expr::Op { oid, args, .. } if is_eq(*oid) => match args.as_slice() {
            [Expr::Col { id, .. }, v] | [v, Expr::Col { id, .. }] if v.is_constant() => {
                1.0 / distinct(*id, r)
            }
            _ => DEFAULT_EQ_SEL,
        },
        Expr::Op { oid, .. } if is_ineq(*oid) => DEFAULT_INEQ_SEL,
        Expr::IsNull { negated: false, .. } => DEFAULT_EQ_SEL,
        _ => 0.5,
    }
}

/// The fraction of the cross product of `l` and `r` that `e` keeps.
pub(super) fn join_selectivity(e: &Expr, l: &Rel, r: &Rel) -> f64 {
    match e {
        Expr::And(v) => v.iter().map(|e| join_selectivity(e, l, r)).product(),
        Expr::Op { oid, args, .. } if is_eq(*oid) => match args.as_slice() {
            // Told of one side as of the other (`implied.rs`): it keeps all that they kept.
            [Expr::Col { id: a, .. }, Expr::Col { id: b, .. }]
                if [a, b]
                    .iter()
                    .all(|c| has_one_value(**c, l) || has_one_value(**c, r)) =>
            {
                1.0
            }
            [Expr::Col { id: a, .. }, Expr::Col { id: b, .. }] => {
                let nd = |id: ColId| {
                    let (dl, dr) = (distinct(id, l), distinct(id, r));
                    if has_col(l, id) { dl } else { dr }
                };
                1.0 / nd(*a).max(nd(*b))
            }
            _ => DEFAULT_EQ_SEL,
        },
        Expr::Op { oid, .. } if is_ineq(*oid) => DEFAULT_INEQ_SEL,
        _ => 0.5,
    }
}

fn has_col(r: &Rel, id: ColId) -> bool {
    r.output().iter().any(|(c, _)| *c == id)
}
