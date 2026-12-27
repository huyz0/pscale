//! Every expression of a plan, those of its init values with it.

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{InitValue, KeyPart, PhysicalPlan as P, Query};

/// Calls `f` on every expression of `q`.
pub(super) fn every_expr(q: &mut Query, f: &mut impl FnMut(&mut X)) {
    for v in &mut q.init {
        if let InitValue::Expr(e) = v {
            f(e);
        }
        v.plans_mut().for_each(|p| each_expr(p, f));
    }
    each_expr(&mut q.root, f);
}

/// Calls `f` on every expression of `p` and its inputs, and on the reference to an init value that
/// a `Common` or a `Lateral` has.
pub(super) fn each_expr(p: &mut P, f: &mut impl FnMut(&mut X)) {
    let opt = |e: &mut Option<X>, f: &mut dyn FnMut(&mut X)| {
        if let Some(e) = e {
            f(e);
        }
    };
    match p {
        P::Values { rows, .. } => rows.iter_mut().flatten().for_each(&mut *f),
        P::Common { index, .. } => reference(index, f),
        P::Lateral {
            input, index, args, ..
        } => {
            reference(index, f);
            args.iter_mut().for_each(|(e, _)| f(e));
            each_expr(input, f);
        }
        P::SeqScan { filter, .. } => opt(filter, f),
        P::IndexScan { lo, hi, filter, .. } => {
            for b in lo.iter_mut().chain(hi.iter_mut()) {
                b.values.iter_mut().for_each(&mut *f);
            }
            opt(filter, f);
        }
        P::IndexProbe { key, filter, .. } => {
            key.iter_mut()
                .flat_map(KeyPart::exprs_mut)
                .for_each(&mut *f);
            opt(filter, f);
        }
        P::PkGet { key, filter, .. } => {
            key.iter_mut().for_each(&mut *f);
            opt(filter, f);
        }
        P::Keyed { input, .. } | P::Gather { input } => each_expr(input, f),
        P::Filter { input, predicate } => {
            f(predicate);
            each_expr(input, f);
        }
        P::Project { input, exprs } => {
            exprs.iter_mut().for_each(|(e, _)| f(e));
            each_expr(input, f);
        }
        P::Expand {
            input, sets, on, ..
        } => {
            sets.iter_mut().flat_map(|s| &mut s.args).for_each(&mut *f);
            opt(on, f);
            each_expr(input, f);
        }
        P::HashAggregate {
            input,
            group_by,
            aggs,
        } => {
            group_by.iter_mut().for_each(|(e, _)| f(e));
            for (a, _) in aggs {
                a.exprs_mut().for_each(&mut *f);
                a.direct.iter_mut().for_each(&mut *f);
            }
            each_expr(input, f);
        }
        P::Window {
            input,
            frame,
            calls,
            ..
        } => {
            frame.exprs_mut().for_each(&mut *f);
            let calls = calls.iter_mut();
            calls.flat_map(|(c, _)| c.exprs_mut()).for_each(&mut *f);
            each_expr(input, f);
        }
        P::Sort { input, keys } => {
            keys.iter_mut().for_each(|k| f(&mut k.expr));
            each_expr(input, f);
        }
        P::Nearest {
            input,
            path,
            query,
            beside,
            rest,
            below,
            ..
        } => {
            f(query);
            beside
                .iter_mut()
                .flat_map(|b| b.exprs_mut())
                .for_each(&mut *f);
            below.iter_mut().for_each(&mut *f);
            each_expr(input, f);
            path.iter_mut().chain(rest).for_each(|p| each_expr(p, f));
        }
        P::Ranking { input, query, .. } => {
            f(query);
            each_expr(input, f);
        }
        P::Matching {
            input,
            path,
            exact,
            any,
            ..
        } => {
            any.iter_mut().flat_map(|m| m.exprs_mut()).for_each(&mut *f);
            each_expr(input, f);
            path.iter_mut().chain(exact).for_each(|p| each_expr(p, f));
        }
        P::First { input, .. } => each_expr(input, f),
        P::LockRows { input, again, .. } => {
            let leaves = again.leaves.iter_mut();
            leaves.for_each(|l| reference(&mut l.work, f));
            each_expr(input, f);
            each_expr(&mut again.plan, f);
        }
        P::Limit {
            input,
            limit,
            offset,
        } => {
            opt(limit, f);
            opt(offset, f);
            each_expr(input, f);
        }
        P::Append { inputs, .. } => inputs.iter_mut().for_each(|i| each_expr(i, f)),
        P::HashJoin {
            left,
            right,
            keys,
            residual,
            ..
        } => {
            for (l, r) in keys {
                f(l);
                f(r);
            }
            opt(residual, f);
            each_expr(left, f);
            each_expr(right, f);
        }
        P::NestedLoopJoin {
            left,
            right,
            predicate,
            ..
        } => {
            opt(predicate, f);
            each_expr(left, f);
            each_expr(right, f);
        }
        P::Insert {
            source,
            returning,
            check,
            conflict,
            ..
        } => {
            let update = super::joined::do_update(conflict);
            update.into_iter().for_each(|p| each_expr(p, f));
            returning.iter_mut().for_each(|(e, _)| f(e));
            opt(check, f);
            each_expr(source, f);
        }
        P::Delete {
            source,
            returning,
            joined,
            ..
        } => {
            returning.iter_mut().for_each(|(e, _)| f(e));
            each_expr(source, f);
            super::joined::recheck(joined)
                .into_iter()
                .for_each(|p| each_expr(p, f));
        }
        P::Update {
            source,
            assignments,
            returning,
            check,
            joined,
            ..
        } => {
            super::joined::recheck(joined)
                .into_iter()
                .for_each(|p| each_expr(p, f));
            assignments.iter_mut().for_each(|(_, e)| f(e));
            returning.iter_mut().for_each(|(e, _)| f(e));
            opt(check, f);
            each_expr(source, f);
        }
        _ => {}
    }
}

/// Calls `f` on the reference to the init value `index`.
fn reference(index: &mut usize, f: &mut impl FnMut(&mut X)) {
    let ty = pscale_exec::types::SqlType::BOOL;
    let mut e = X::InitRef { index: *index, ty };
    f(&mut e);
    if let X::InitRef { index: now, .. } = e {
        *index = now;
    }
}
