//! The conditions that a full join may have: Postgres runs one by hashing or by merging, never as a
//! nested loop, and refuses what neither can do. So what its planner makes of a condition first
//! (`eval_const_expressions`, `canonicalize_qual`) decides here whether a statement runs at all.

use pscale_exec::expr::{BinaryOp, Expr as X, UnaryOp};
use pscale_exec::plan::PhysicalPlan as P;
use pscale_exec::types::{Datum, Field};

use super::hashkeys::keys_of;
use super::paths::{and, conjuncts};
use crate::error::{SqlError, SqlResult, SqlState};

/// Simplifies the folded condition of a full join over the columns `both`, the first `width` of
/// which are the left's. It has to have an equality of something of one side with something of the
/// other, or read no row at all (`select_mergejoin_clauses`, `hash_inner_and_outer`).
///
/// Postgres refuses more: where a filter above holds a key to a constant, that equality is none for
/// its hash join any more, and any other condition is then one too many. It also refuses what a
/// parameter's value leaves without an equality. The rows are given here.
pub(super) fn condition(on: &mut Option<X>, both: &[Field], width: usize) -> SqlResult<()> {
    let Some(e) = on.take() else {
        return Ok(());
    };
    let parts = conjuncts(simple(e));
    let has_key = |parts: &[X]| parts.iter().any(|e| keys_of(e, both, width).is_some());
    let mut fine = parts.iter().all(is_value) || has_key(&parts);
    *on = and(parts);
    // What a test of parameters alone comes to, Postgres knows when it plans.
    if let (false, Some(e)) = (fine, &*on) {
        fine = [true, false].into_iter().any(|is| {
            let parts = conjuncts(simple(known(e.clone(), is)));
            parts.iter().all(is_value) || has_key(&parts)
        });
    }
    match fine {
        true => Ok(()),
        false => Err(SqlError::new(
            SqlState::FEATURE_NOT_SUPPORTED,
            "FULL JOIN is only supported with merge-joinable or hash-joinable join conditions",
        )),
    }
}

/// Whether `p` was found to give no row: a join of two such has none either.
pub(super) fn is_empty(p: &P) -> bool {
    match p {
        P::Values { rows, .. } => rows.is_empty(),
        P::Project { input, .. } => is_empty(input),
        _ => false,
    }
}

/// Whether `e` is a constant, or will be one once the parameters are known.
fn is_value(e: &X) -> bool {
    let mut param = false;
    e.visit(&mut |x| param |= matches!(x, X::Param { .. }));
    matches!(e, X::Literal { .. }) || param && super::paths::fixed(e)
}

/// `e`, a condition, with `is` for each test in it that reads parameters alone.
fn known(e: X, is: bool) -> X {
    match e {
        X::Literal { .. } => e,
        e if is_value(&e) => X::lit(Datum::Bool(is)),
        X::And(v) => X::And(v.into_iter().map(|e| known(e, is)).collect()),
        X::Or(v) => X::Or(v.into_iter().map(|e| known(e, is)).collect()),
        X::Unary {
            op: UnaryOp::Not,
            arg,
        } => X::Unary {
            op: UnaryOp::Not,
            arg: Box::new(known(*arg, is)),
        },
        X::Binary { op, left, right } if tests(&left) || tests(&right) => X::Binary {
            op,
            left: Box::new(known(*left, is)),
            right: Box::new(known(*right, is)),
        },
        e => e,
    }
}

/// Whether `e` is a comparison or some of them.
fn tests(e: &X) -> bool {
    match e {
        X::And(_) | X::Or(_) => true,
        X::Unary { op, .. } => *op == UnaryOp::Not,
        X::Binary { op, .. } => op.is_comparison(),
        _ => false,
    }
}

/// `e`, a condition, with its `NOT`s moved in (`negate_clause`), no comparison with `true` or
/// `false`, and what each side of an `OR` asks for before it (`process_duplicate_ors`).
fn simple(e: X) -> X {
    match e {
        X::Unary {
            op: UnaryOp::Not,
            arg,
        } => not(*arg),
        X::Binary {
            op: op @ (BinaryOp::Eq | BinaryOp::Ne),
            left,
            right,
        } => match (truth(&left), truth(&right)) {
            (_, Some(is)) if is == (op == BinaryOp::Eq) => simple(*left),
            (_, Some(_)) => not(*left),
            (Some(is), _) if is == (op == BinaryOp::Eq) => simple(*right),
            (Some(_), _) => not(*right),
            _ => X::Binary { op, left, right },
        },
        X::And(v) => {
            let parts: Vec<X> = v.into_iter().flat_map(|e| conjuncts(simple(e))).collect();
            // A null is as good as false here.
            if parts.iter().any(|e| is_null(e) || truth(e) == Some(false)) {
                return X::lit(Datum::Bool(false));
            }
            and(parts).unwrap_or_else(|| X::lit(Datum::Bool(true)))
        }
        X::Or(v) => either(v.into_iter().map(simple).collect()),
        e => e,
    }
}

/// `true` or `false`, if `e` is one.
fn truth(e: &X) -> Option<bool> {
    match e {
        X::Literal {
            value: Datum::Bool(b),
            ..
        } => Some(*b),
        _ => None,
    }
}

fn is_null(e: &X) -> bool {
    let null = Datum::Null;
    matches!(e, X::Literal { value, .. } if *value == null)
}

/// `NOT e`.
fn not(e: X) -> X {
    match e {
        e if is_null(&e) => e,
        X::Unary {
            op: UnaryOp::Not,
            arg,
        } => simple(*arg),
        X::Binary { op, left, right } if matches!(op, BinaryOp::Eq | BinaryOp::Ne) => {
            let op = match op {
                BinaryOp::Eq => BinaryOp::Ne,
                _ => BinaryOp::Eq,
            };
            simple(X::Binary { op, left, right })
        }
        X::And(v) => either(v.into_iter().map(not).collect()),
        X::Or(v) => simple(X::And(v.into_iter().map(not).collect())),
        e => X::Unary {
            op: UnaryOp::Not,
            arg: Box::new(simple(e)),
        },
    }
}

/// The `OR` of `v`: the conjuncts that all of them have, and the `OR` of what is left of each.
fn either(v: Vec<X>) -> X {
    let mut sides: Vec<Vec<X>> = Vec::with_capacity(v.len());
    for e in v {
        match e {
            X::Or(v) => sides.extend(v.into_iter().map(conjuncts)),
            e if is_null(&e) || truth(&e) == Some(false) => {}
            e => sides.push(conjuncts(e)),
        }
    }
    if sides.is_empty() {
        return X::lit(Datum::Bool(false));
    }
    let of_first = sides.first().cloned().unwrap_or_default();
    let mut common: Vec<X> = Vec::new();
    for e in of_first {
        if !e.is_volatile() && !common.contains(&e) && sides.iter().all(|s| s.contains(&e)) {
            common.push(e);
        }
    }
    for s in &mut sides {
        s.retain(|e| !common.contains(e));
    }
    // With nothing left of one of them, the others say no more.
    if sides.iter().all(|s| !s.is_empty()) {
        let rest = sides.into_iter().filter_map(and).collect();
        common.push(X::Or(rest));
    }
    and(common).unwrap_or_else(|| X::lit(Datum::Bool(true)))
}
