//! Orders each node's conjuncts by evaluation cost, as Postgres's `order_qual_clauses` does:
//! a stable sort by the per-tuple cost `cost_qual_eval` gives each clause, so a cheap test that
//! rejects a row runs before a costly one, and before one that would raise an error on that
//! row. The executor evaluates `AND` arms in plan order, so this order is visible: with
//! `1 / (b - 10) > 0 AND a <> 1` Postgres never divides on the row where `a = 1`.
//!
//! Costs are in units of `cpu_operator_cost`, and an expression that reads no column costs
//! nothing: Postgres has folded it to a constant. Otherwise an operator, function or cast counts 1,
//! an `IN` list or an `ANY` half an operator per element (Postgres's estimate for a
//! `ScalarArrayOpExpr`), or 2 where Postgres hashes the elements, and columns, constants, parameters, `AND`, `OR`, `NOT`, null and boolean tests,
//! `CASE` and `COALESCE` count nothing beyond their arguments. A cast counts 1 whatever its
//! kind; Postgres counts a binary-compatible relabelling 0 and an I/O cast 2, which reorders
//! only conjuncts that differ by nothing else. Postgres does not hash the elements where the two
//! sides are of different types, which are cast to one here.
//!
//! A scan's filter first takes the order of Postgres's `baserestrictinfo`: an equality that
//! reads the scanned row (against a constant, a parameter, an init value or another
//! expression of the row) joins an equivalence class instead of the list, and comes back as a
//! derived clause after the others (`generate_base_implied_equalities`). So
//! `z = 5 AND x > 1000` runs `x > 1000` first even at equal cost.

use pscale_exec::arrays::{ArrayOp, Test};
use pscale_exec::expr::{BinaryOp, Expr as X, UnaryOp};
use pscale_exec::plan::PhysicalPlan as P;
use pscale_exec::types::Datum;
use pscale_exec::types::array::ArrayRef;

/// The per-row cost of evaluating `e`, in operator units, doubled so that the half-operator
/// `IN` element stays an integer.
fn cost(e: &X) -> u64 {
    // Postgres folds an expression that reads no column to a constant before costing it (or
    // raises while planning); here it is folded, or computed once as an init value.
    if !reads_columns(e) && !e.is_volatile() {
        return 0;
    }
    let own = match e {
        X::Unary {
            op: UnaryOp::Neg, ..
        }
        | X::Binary { .. }
        | X::Func { .. }
        | X::Cast { .. } => 2,
        X::NullIf { .. } => 2,
        X::InList { list, .. } => {
            let fixed = !list.iter().any(reads_columns);
            elements(list.len() as u64, fixed)
        }
        X::Array {
            op: ArrayOp::Any { test, all },
            args,
            ..
        } => {
            let equal = match all {
                false => Test::Op(BinaryOp::Eq),
                true => Test::Op(BinaryOp::Ne),
            };
            let hashed = *test == equal && is_folded(&args[1]);
            elements(array_len(&args[1]), hashed)
        }
        X::Array {
            op: ArrayOp::Call(_),
            ..
        } => 2,
        X::Extreme { .. } => 1,
        X::Subplan { .. } => SUBPLAN,
        X::Case {
            operand: Some(_),
            whens,
            ..
        } => 2 * whens.len() as u64,
        _ => 0,
    };
    let mut sum = own;
    children(e, &mut |c| sum += cost(c));
    sum
}

/// What a subquery's run for a row is taken to cost: more than whatever is computed of the row alone.
const SUBPLAN: u64 = 10_000;

/// What comparing with each of `n` elements costs, or, from `MIN_ARRAY_SIZE_FOR_HASHED_SAOP`
/// elements on, looking a value up among those that can be `hashed`.
fn elements(n: u64, hashed: bool) -> u64 {
    match hashed && n >= 9 {
        true => 4,
        false => n,
    }
}

/// `estimate_array_length`. Postgres knows the array that a parameter or a literal of a cached
/// plan holds and this plan does not: most are short.
fn array_len(e: &X) -> u64 {
    match e {
        X::Literal {
            value: Datum::Array(b),
            ..
        } => ArrayRef::new(b).map_or(0, |a| a.len() as u64),
        X::Array {
            op: ArrayOp::Build { nested: false },
            args,
            ..
        } => args.len() as u64,
        X::Param { .. } => 1,
        X::Cast { arg, .. } => array_len(arg),
        _ => 10,
    }
}

/// Calls `f` on each direct sub-expression of `e`.
fn children(e: &X, f: &mut impl FnMut(&X)) {
    match e {
        X::Unary { arg, .. } | X::Cast { arg, .. } | X::AssignCast { arg, .. } => f(arg),
        X::Binary { left, right, .. } | X::NullIf { left, right } => {
            f(left);
            f(right);
        }
        X::And(es)
        | X::Or(es)
        | X::Coalesce(es)
        | X::Extreme { args: es, .. }
        | X::Func { args: es, .. }
        | X::Array { args: es, .. } => es.iter().for_each(f),
        X::Subplan { args, .. } => args.iter().for_each(|(a, _)| f(a)),
        X::InList { arg, list, .. } => {
            f(arg);
            list.iter().for_each(f);
        }
        X::Case {
            operand,
            whens,
            otherwise,
        } => {
            operand.iter().for_each(|o| f(o));
            for (w, t) in whens {
                f(w);
                f(t);
            }
            otherwise.iter().for_each(|o| f(o));
        }
        _ => {}
    }
}

/// `e` with its top-level conjuncts in cost order, ties kept in written order.
fn order(e: &mut X) {
    if let X::And(arms) = e {
        arms.sort_by_cached_key(cost);
    }
}

fn order_opt(e: &mut Option<X>) {
    if let Some(e) = e {
        order(e);
    }
}

/// Whether Postgres has the value of `e` when it plans.
fn is_folded(e: &X) -> bool {
    let mut any = false;
    e.visit(&mut |x| any |= matches!(x, X::Column(_) | X::InitRef { .. }));
    !any
}

fn reads_columns(e: &X) -> bool {
    let mut any = false;
    e.visit(&mut |x| any |= matches!(x, X::Column(_)));
    any
}

/// An equality reading the row: its sides join an equivalence class.
fn joins_class(e: &X) -> bool {
    if e.is_volatile() {
        return false;
    }
    matches!(e, X::Binary { op: BinaryOp::Eq, left, right }
        if reads_columns(left) || reads_columns(right))
}

/// A scan filter: equivalence-class equalities after the other conjuncts, then by cost.
fn order_scan(e: &mut Option<X>) {
    if let Some(X::And(arms)) = e {
        let (mut rest, classes): (Vec<X>, Vec<X>) = std::mem::take(arms)
            .into_iter()
            .partition(|a| !joins_class(a));
        rest.extend(classes);
        *arms = rest;
    }
    order_opt(e);
}

/// Orders the conjuncts of every scan filter, filter and join predicate in `p`.
pub(crate) fn order_quals(p: &mut P) {
    match p {
        P::SeqScan { filter, .. }
        | P::IndexScan { filter, .. }
        | P::IndexProbe { filter, .. }
        | P::PkGet { filter, .. } => order_scan(filter),
        P::Keyed { input, .. } => order_quals(input),
        P::Filter { input, predicate } => {
            order(predicate);
            order_quals(input);
        }
        P::HashJoin {
            left,
            right,
            residual: pred,
            ..
        }
        | P::NestedLoopJoin {
            left,
            right,
            predicate: pred,
            ..
        } => {
            order_opt(pred);
            order_quals(left);
            order_quals(right);
        }
        P::Project { input, .. }
        | P::Expand { input, .. }
        | P::Lateral { input, .. }
        | P::HashAggregate { input, .. }
        | P::Window { input, .. }
        | P::Sort { input, .. }
        | P::First { input, .. }
        | P::Ranking { input, .. }
        | P::Limit { input, .. } => order_quals(input),
        P::LockRows { input, again, .. } => {
            order_quals(input);
            order_quals(&mut again.plan);
        }
        P::Append { inputs, .. } => inputs.iter_mut().for_each(order_quals),
        P::Nearest {
            input, path, rest, ..
        } => {
            order_quals(input);
            path.iter_mut().chain(rest).for_each(|p| order_quals(p));
        }
        P::Matching {
            input, path, exact, ..
        } => {
            order_quals(input);
            path.iter_mut().chain(exact).for_each(|p| order_quals(p));
        }
        P::Insert {
            source, conflict, ..
        } => {
            order_quals(source);
            super::joined::do_update(conflict).map(order_quals);
        }
        P::Update { source, joined, .. } | P::Delete { source, joined, .. } => {
            order_quals(source);
            super::joined::recheck(joined).map(order_quals);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests;
