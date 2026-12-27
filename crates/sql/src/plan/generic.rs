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
use pscale_exec::plan::{InitValue, PhysicalPlan, PhysicalPlan as P, Query};
use pscale_exec::scalar::eval::Env;
use pscale_exec::types::{Datum, Field};

use super::every::every_expr;
use super::program::Program;
use super::slot::{Slot, slot_to_param};
use super::{By, PlanSettings, gather};
use crate::bind::{Bound, Statement};
use crate::error::SqlResult;
use crate::feedback::{Learn, Notes};
use crate::ir::{Expr, Rel};
use crate::search::keep_configurations;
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
    /// What it learns from its runs, if it joins.
    pub learn: Option<Arc<Learn>>,
}

impl Generic {
    /// Whether a literal is a `regclass`, whose name may be another relation's once the catalog
    /// changed. Postgres notes these alone (`fix_expr_common`), and not those in an array.
    pub(crate) fn names_relations(&self) -> bool {
        self.slots.iter().any(|s| s.ty.oid == REGCLASS)
    }

    /// Whether it pairs rows that no condition ties, where neither side is one row by its key: right only where both
    /// are few, and the worse the more they are.
    pub(crate) fn pairs_all(&self) -> bool {
        fn pairs(p: &PhysicalPlan) -> bool {
            let is_one = |p: &PhysicalPlan| matches!(p, PhysicalPlan::PkGet { .. });
            let all = match p {
                PhysicalPlan::NestedLoopJoin {
                    left,
                    right,
                    predicate: None,
                    ..
                } => !is_one(left) && !is_one(right),
                _ => false,
            };
            all || p.children().into_iter().any(pairs)
        }
        let init = self.query.init.iter().flat_map(InitValue::plans);
        init.chain([&self.query.root]).any(pairs)
    }

    /// The slots' values, as the plan's `text` has them, converted under `env`.
    pub(crate) fn values(&self, env: &Env<'_>, text: &str) -> SqlResult<Vec<Datum>> {
        let slots = self.slots.iter();
        slots.map(|s| s.read(&s.value, env, text, s.loc)).collect()
    }
}

/// Plans `bound` generic over its slotted literals.
pub fn plan_generic(bound: Bound, settings: &PlanSettings) -> SqlResult<Generic> {
    plan_for(bound, settings, &Env::default())
}

/// The same for the values that the literals have under `env`: if some are known to keep other rows
/// than most do, it is their plan.
pub(crate) fn plan_for(
    mut bound: Bound,
    settings: &PlanSettings,
    env: &Env<'_>,
) -> SqlResult<Generic> {
    let first = u32::try_from(bound.params.len()).unwrap_or(u32::MAX);
    let mut slots: Vec<Slot> = Vec::new();
    let mut by_loc = BTreeMap::new();
    for_each_expr(&mut bound.stmt, &mut |e| {
        keep_configurations(e);
        slot_to_param(e, first, &mut slots, &mut by_loc)
    });
    let history = bound.history.take().filter(|_| settings.feedback);
    let notes = history.map(|h| Notes::new(h, &slots, first, env));
    let by = By {
        sizes: &bound.sizes,
        settings,
        notes: notes.as_ref(),
    };
    let (mut query, mut views) = super::plan_statement(bound.stmt, bound.next_col, by)?;
    views.shift(hoist(&mut query, first));
    let mut bytes = weight(&mut query);
    // Of a statement with several writes no query is all of it, and pieces that run elsewhere tell no counts.
    let is_apart = |v: &InitValue| matches!(v, InitValue::Write(..));
    let is_one = |q: &Query| !(q.init.iter().any(is_apart) || gather::is_in(q));
    let learn = notes.filter(|_| is_one(&query)).and_then(|n| {
        let (history, parts) = n.done();
        (!parts.is_empty()).then(|| Learn::new(history, parts, first))
    });
    let pieces = learn.as_ref().map_or_else(Arc::default, Learn::pieces);
    let query = Arc::new(Ready::new(query).counting(pieces));
    let program = Program::new(&query, &views)?;
    // A write's source, recheck and `RETURNING` are queries of their own.
    bytes *= match &program {
        Program::Read(_) => 1,
        Program::Write(_) => 4,
        Program::With(w) => 4 * (w.before.len() + 1 + w.after.len()),
    };
    Ok(Generic {
        program,
        query,
        first,
        slots,
        bytes: bytes + learn.as_ref().map_or(0, Learn::bytes),
        learn: learn.map(Arc::new),
    })
}

/// Calls `f` on every top-level expression of `stmt` (`f` descends itself).
pub(crate) fn for_each_expr(stmt: &mut Statement, f: &mut impl FnMut(&mut Expr)) {
    for rel in stmt.sources_mut().into_iter().flatten() {
        for_each_rel_expr(rel, f);
    }
    stmt.each_expr_mut(f);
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
        X::Column(_) | X::Param { .. } | X::InitRef { .. } | X::Subplan { .. } => None,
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

pub(crate) fn children_mut(e: &mut X, f: &mut impl FnMut(&mut X)) {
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
        X::Subplan { args, .. } => args.iter_mut().for_each(|(a, _)| f(a)),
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
/// another with the checked plan. And of what the rows of its tables lack, which a plan may keep
/// after the catalog has let it go.
fn columns(p: &P) -> usize {
    let lacked = |t: &pscale_exec::plan::TableRef| t.short.as_ref().map_or(0, |s| s.growth());
    let own = match p {
        P::SeqScan { table, .. }
        | P::IndexScan { table, .. }
        | P::IndexProbe { table, .. }
        | P::PkGet { table, .. } => {
            let field = |f: &Field| std::mem::size_of::<Field>() + f.name.len();
            table.columns.iter().map(field).sum::<usize>() + lacked(table)
        }
        P::Insert { table, .. } => lacked(table),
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
/// those it reads are not one value. Returns how many go first.
fn hoist(q: &mut Query, first: u32) -> usize {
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
    let moved = extra.len();
    if moved == 0 {
        return 0;
    }
    let mut renumber = |e: &mut X| shift_inits(e, own, moved);
    every_expr(q, &mut renumber);
    for v in &mut q.init {
        match v {
            InitValue::Recursion(r) => r.work += moved,
            InitValue::Subplan(s) => {
                s.first += moved;
                s.known.iter_mut().for_each(|k| k.set += moved);
            }
            _ => {}
        }
    }
    q.init.splice(0..0, extra);
    moved
}

/// Renumbers init references for `moved` hoisted values placed before the `own` there were.
fn shift_inits(e: &mut X, own: usize, moved: usize) {
    if let X::InitRef { index, .. } | X::Subplan { index, .. } = e {
        *index = if *index < own {
            *index + moved
        } else {
            *index - own
        };
    }
    children_mut(e, &mut |c| shift_inits(c, own, moved));
}

#[cfg(test)]
#[path = "generic_tests.rs"]
mod weight_tests;
