//! Plans generic over a statement's literals, for the plan cache (OQ-52). Each literal the
//! binder left a slot on becomes a parameter numbered after the statement's own, so one plan
//! serves every text that differs only in those literals; the literal's text is converted to
//! its type when the statement runs, under the session's settings. An immutable expression over
//! slots and constants alone, which Postgres would fold while planning, becomes an init value
//! evaluated before the first row, so it raises Postgres's plan-time error (`1/0` on an empty
//! table) at the same point of the statement's life.

use std::collections::BTreeMap;
use std::sync::Arc;

use pscale_exec::expr::Expr as X;
use pscale_exec::ops::Ready;
use pscale_exec::plan::{InitValue, KeyPart, PhysicalPlan as P, Query};
use pscale_exec::scalar::eval::Env;
use pscale_exec::types::{Datum, Field};

use super::PlanSettings;
use super::program::Program;
use super::slot::{Slot, slot_to_param};
use crate::bind::{Bound, Statement};
use crate::error::SqlResult;
use crate::ir::{Expr, Rel};
use crate::types::REGCLASS;

/// A plan generic over its slots, and the slots by parameter number past `first`.
#[derive(Clone, Debug)]
pub struct Generic {
    /// The plan; slot `k` is parameter `first + k + 1`.
    pub query: Arc<Ready>,
    /// The same in the form its runner wants.
    pub program: Program,
    /// The statement's own parameter count: slots are numbered after them.
    pub first: u32,
    /// The slots, in parameter order.
    pub slots: Vec<Slot>,
    /// A rough size of the plan in bytes, for a cache's budget: its expression nodes, each
    /// counted twice for what they own, over a fixed floor for the plan nodes.
    pub bytes: usize,
}

impl Generic {
    /// Whether a literal is a `regclass`, whose name may be another relation's once the catalog
    /// changed. Postgres notes these alone (`fix_expr_common`), and not those in an array.
    pub(crate) fn names_relations(&self) -> bool {
        self.slots.iter().any(|s| s.ty.oid == REGCLASS)
    }

    /// The slots' values, as the plan's `text` has them, converted under `env`.
    pub(crate) fn values(&self, env: &Env<'_>, text: &str) -> SqlResult<Vec<Datum>> {
        let slots = self.slots.iter();
        slots.map(|s| s.read(&s.value, env, text, s.loc)).collect()
    }
}

/// Plans `bound` generic over its slotted literals.
pub fn plan_generic(mut bound: Bound, settings: &PlanSettings) -> SqlResult<Generic> {
    let first = u32::try_from(bound.params.len()).unwrap_or(u32::MAX);
    let mut slots: Vec<Slot> = Vec::new();
    let mut by_loc = BTreeMap::new();
    for_each_expr(&mut bound.stmt, &mut |e| {
        slot_to_param(e, first, &mut slots, &mut by_loc)
    });
    let mut query = super::plan_statement(bound.stmt, bound.next_col, (&bound.sizes, settings))?;
    hoist(&mut query, first);
    let mut bytes = weight(&mut query);
    let query = Arc::new(Ready::new(query));
    let program = Program::new(&query)?;
    if let Program::Write(_) = program {
        // Its source, recheck and `RETURNING` are queries of their own.
        bytes *= 4;
    }
    Ok(Generic {
        program,
        query,
        first,
        slots,
        bytes,
    })
}

/// Calls `f` on every top-level expression of `stmt` (`f` descends itself).
pub(crate) fn for_each_expr(stmt: &mut Statement, f: &mut impl FnMut(&mut Expr)) {
    match stmt {
        Statement::Select { rel, .. } => for_each_rel_expr(rel, f),
        Statement::Insert {
            source,
            returning,
            check,
            ..
        } => {
            for_each_rel_expr(source, f);
            returning.iter_mut().for_each(|(_, e)| f(e));
            check.iter_mut().for_each(f);
        }
        Statement::Delete {
            source, returning, ..
        } => {
            for_each_rel_expr(source, f);
            returning.iter_mut().for_each(|(_, e)| f(e));
        }
        Statement::Update {
            source,
            assignments,
            returning,
            check,
            ..
        } => {
            for_each_rel_expr(source, f);
            assignments.iter_mut().for_each(|(_, e)| f(e));
            returning.iter_mut().for_each(|(_, e)| f(e));
            check.iter_mut().for_each(f);
        }
    }
}

pub(crate) fn for_each_rel_expr(rel: &mut Rel, f: &mut impl FnMut(&mut Expr)) {
    rel.each_expr_mut(&mut *f);
    for i in rel.inputs_mut() {
        for_each_rel_expr(i, f);
    }
}

/// Whether `e` reads only constants and slots (`Some(true)` when at least one slot).
fn over_slots(e: &X, first: u32) -> Option<bool> {
    match e {
        X::Literal { .. } => Some(false),
        X::Param { index, .. } if *index > first => Some(true),
        X::Column(_) | X::Param { .. } | X::InitRef { .. } => None,
        // Every row computes its own.
        X::Func { func, .. } if func.is_volatile() => None,
        X::Array { op, .. } if op.is_volatile() => None,
        e => {
            let mut any = false;
            let mut ok = true;
            children(e, &mut |c| match over_slots(c, first) {
                Some(s) => any |= s,
                None => ok = false,
            });
            ok.then_some(any)
        }
    }
}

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

pub(super) fn children_mut(e: &mut X, f: &mut impl FnMut(&mut X)) {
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
        | X::Array { args: es, .. } => es.iter_mut().for_each(f),
        X::InList { arg, list, .. } => {
            f(arg);
            list.iter_mut().for_each(f);
        }
        X::Case {
            operand,
            whens,
            otherwise,
        } => {
            if let Some(o) = operand {
                f(o);
            }
            for (w, t) in whens {
                f(w);
                f(t);
            }
            if let Some(o) = otherwise {
                f(o);
            }
        }
        _ => {}
    }
}

/// Replaces each largest expression over slots and constants (not a bare slot or constant)
/// with an init value numbered from `base`.
fn hoist_expr(e: &mut X, first: u32, base: usize, extra: &mut Vec<InitValue>) {
    if !matches!(e, X::Param { .. } | X::Literal { .. })
        && over_slots(e, first) == Some(true)
        && let Ok(ty) = e.ty(&[])
    {
        let index = base + extra.len();
        let taken = std::mem::replace(e, X::InitRef { index, ty });
        extra.push(InitValue::Expr(taken));
        return;
    }
    children_mut(e, &mut |c| hoist_expr(c, first, base, extra));
}

fn weight(q: &mut Query) -> usize {
    fn count(e: &mut X, n: &mut usize) {
        *n += 1;
        // A literal's heap, in expression-sized units.
        if let X::Literal { value, .. } = e {
            let heap = match value {
                Datum::Text(s) | Datum::Json(s) | Datum::JsonPath(s) => s.len(),
                Datum::Bytea(b) | Datum::Array(b) | Datum::Jsonb(b) | Datum::Packed(_, b) => {
                    b.len()
                }
                _ => 0,
            };
            *n += heap.div_ceil(std::mem::size_of::<X>());
        }
        children_mut(e, &mut |c| count(c, n));
    }
    let mut n = 0;
    let mut f = |e: &mut X| count(e, &mut n);
    every_expr(q, &mut f);
    let subqueries = q.init.iter().flat_map(InitValue::plans);
    let columns: usize = subqueries.chain([&q.root]).map(columns).sum();
    1024 + 2 * n * std::mem::size_of::<X>() + 2 * columns
}

/// The bytes of the column lists of the tables `p` reads: the plan has one and the executor keeps
/// another with the checked plan.
fn columns(p: &P) -> usize {
    let own = match p {
        P::SeqScan { table, .. }
        | P::IndexScan { table, .. }
        | P::IndexProbe { table, .. }
        | P::PkGet { table, .. } => {
            let field = |f: &Field| std::mem::size_of::<Field>() + f.name.len();
            table.columns.iter().map(field).sum()
        }
        _ => 0,
    };
    own + p.children().into_iter().map(columns).sum::<usize>()
}

/// Whether `e` calls the function `name`.
fn calls(e: &X, name: &str) -> bool {
    let mut found = false;
    e.visit(&mut |x| found |= matches!(x, X::Func { func, .. } if func.name() == name));
    found
}

/// Hoists every expression over slots alone into an init value. A hoisted value reads no init
/// value, and a subquery init value may read one, so the hoisted values go first and the plan's
/// own move past them: every init value then reads only earlier ones. Where a query sets settings,
/// those it reads are not one value.
fn hoist(q: &mut Query, first: u32) {
    let own = q.init.len();
    let mut extra = Vec::new();
    let mut sets = false;
    let mut look = |e: &mut X| sets |= calls(e, "set_config");
    every_expr(q, &mut look);
    let mut f = |e: &mut X| {
        if !(sets && calls(e, "current_setting")) {
            hoist_expr(e, first, own, &mut extra);
        }
    };
    every_expr(q, &mut f);
    if extra.is_empty() {
        return;
    }
    let moved = extra.len();
    let mut renumber = |e: &mut X| shift_inits(e, own, moved);
    every_expr(q, &mut renumber);
    for v in &mut q.init {
        if let InitValue::Recursion(r) = v {
            r.work += moved;
        }
    }
    q.init.splice(0..0, extra);
}

/// Renumbers init references for `moved` hoisted values placed before the `own` there were.
fn shift_inits(e: &mut X, own: usize, moved: usize) {
    if let X::InitRef { index, .. } = e {
        *index = if *index < own {
            *index + moved
        } else {
            *index - own
        };
        return;
    }
    children_mut(e, &mut |c| shift_inits(c, own, moved));
}

/// Calls `f` on every expression of `q`.
fn every_expr(q: &mut Query, f: &mut impl FnMut(&mut X)) {
    for v in &mut q.init {
        if let InitValue::Expr(e) = v {
            f(e);
        }
        v.plans_mut().for_each(|p| each_expr(p, f));
    }
    each_expr(&mut q.root, f);
}

/// Calls `f` on every expression of `p` and its inputs, and on the reference to an init value that
/// a `Common` is.
fn each_expr(p: &mut P, f: &mut impl FnMut(&mut X)) {
    let opt = |e: &mut Option<X>, f: &mut dyn FnMut(&mut X)| {
        if let Some(e) = e {
            f(e);
        }
    };
    match p {
        P::Values { rows, .. } => rows.iter_mut().flatten().for_each(&mut *f),
        P::Common { index, .. } => {
            let ty = pscale_exec::types::SqlType::BOOL;
            let mut e = X::InitRef { index: *index, ty };
            f(&mut e);
            if let X::InitRef { index: now, .. } = e {
                *index = now;
            }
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
        P::Keyed { input, .. } => each_expr(input, f),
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
            input, path, query, ..
        } => {
            f(query);
            each_expr(input, f);
            path.iter_mut().for_each(|p| each_expr(p, f));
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
            ..
        } => {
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

#[cfg(test)]
#[path = "generic_tests.rs"]
mod weight_tests;
