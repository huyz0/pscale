//! Plans generic over a statement's literals, for the plan cache (OQ-52). Each literal the
//! binder left a slot on becomes a parameter numbered after the statement's own, so one plan
//! serves every text that differs only in those literals; the literal's text is converted to
//! its type when the statement runs, under the session's settings. An immutable expression over
//! slots and constants alone, which Postgres would fold while planning, becomes an init value
//! evaluated before the first row, so it raises Postgres's plan-time error (`1/0` on an empty
//! table) at the same point of the statement's life.

use std::collections::BTreeMap;

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{InitValue, PhysicalPlan as P, Query};
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::types::{Datum, SqlType as XType};

use super::PlanSettings;
use super::lower::{from_exec, literal, ty};
use crate::bind::{Bound, Statement};
use crate::error::SqlResult;
use crate::ir::{Expr, Rel, Value};
use crate::types::SqlType;

/// A literal the plan reads as a parameter: where it starts in the text, the value it had when
/// planned, and the type the statement gave it.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    /// Its byte offset in the statement's text.
    pub loc: u32,
    /// The value in the text the plan was built from.
    pub value: Value,
    /// The type it converts to.
    pub ty: SqlType,
}

impl Slot {
    /// `value`, read as this slot's literal, converted to the slot's type under `env`'s settings,
    /// as Postgres converts a literal: `22P02` and its kin when the text does not convert.
    pub fn datum(&self, value: &Value, env: &Env<'_>) -> SqlResult<Datum> {
        let xt = ty(self.ty)?;
        match (value, xt) {
            (Value::Int(i), t) if t == XType::INT4 => {
                if let Ok(v) = i32::try_from(*i) {
                    return Ok(Datum::Int4(v));
                }
            }
            (Value::Int(i), t) if t == XType::INT8 => return Ok(Datum::Int8(*i)),
            (Value::Str(s), t) if t == XType::TEXT => return Ok(Datum::Text(s.as_str().into())),
            _ => {}
        }
        eval_row(&literal(value, self.ty)?, &[], env).map_err(from_exec)
    }
}

/// A plan generic over its slots, and the slots by parameter number past `first`.
#[derive(Clone, Debug)]
pub struct Generic {
    /// The plan; slot `k` is parameter `first + k + 1`.
    pub query: Query,
    /// The statement's own parameter count: slots are numbered after them.
    pub first: u32,
    /// The slots, in parameter order.
    pub slots: Vec<Slot>,
    /// A rough size of the plan in bytes, for a cache's budget: its expression nodes, each
    /// counted twice for what they own, over a fixed floor for the plan nodes.
    pub bytes: usize,
}

/// Plans `bound` generic over its slotted literals.
pub fn plan_generic(mut bound: Bound, settings: &PlanSettings) -> SqlResult<Generic> {
    let first = u32::try_from(bound.params.len()).unwrap_or(u32::MAX);
    let mut slots: Vec<Slot> = Vec::new();
    let mut by_loc: BTreeMap<u32, u32> = BTreeMap::new();
    for_each_expr(&mut bound.stmt, &mut |e| {
        slot_to_param(e, first, &mut slots, &mut by_loc)
    });
    let mut query = super::plan_statement(bound.stmt, settings)?;
    hoist(&mut query, first);
    let bytes = weight(&mut query);
    Ok(Generic {
        query,
        first,
        slots,
        bytes,
    })
}

fn slot_to_param(e: &mut Expr, first: u32, slots: &mut Vec<Slot>, by_loc: &mut BTreeMap<u32, u32>) {
    if let Expr::Const {
        value,
        ty,
        slot: Some(loc),
    } = e
        && !matches!(value, Value::Null)
    {
        let n = *by_loc.entry(*loc).or_insert_with(|| {
            slots.push(Slot {
                loc: *loc,
                value: value.clone(),
                ty: *ty,
            });
            first + u32::try_from(slots.len()).unwrap_or(u32::MAX)
        });
        *e = Expr::Param { n, ty: *ty };
        return;
    }
    for c in e.children_mut() {
        slot_to_param(c, first, slots, by_loc);
    }
    if let Expr::Subquery { rel, .. } = e {
        for_each_rel_expr(rel, &mut |x| slot_to_param(x, first, slots, by_loc));
    }
}

/// Calls `f` on every top-level expression of `stmt` (`f` descends itself).
pub(crate) fn for_each_expr(stmt: &mut Statement, f: &mut impl FnMut(&mut Expr)) {
    match stmt {
        Statement::Select { rel, .. } => for_each_rel_expr(rel, f),
        Statement::Insert {
            source, returning, ..
        }
        | Statement::Delete {
            source, returning, ..
        } => {
            for_each_rel_expr(source, f);
            returning.iter_mut().for_each(|(_, e)| f(e));
        }
        Statement::Update {
            source,
            assignments,
            returning,
            ..
        } => {
            for_each_rel_expr(source, f);
            assignments.iter_mut().for_each(|(_, e)| f(e));
            returning.iter_mut().for_each(|(_, e)| f(e));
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
        X::And(es) | X::Or(es) | X::Coalesce(es) | X::Func { args: es, .. } => {
            es.iter().for_each(f)
        }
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

fn children_mut(e: &mut X, f: &mut impl FnMut(&mut X)) {
    match e {
        X::Unary { arg, .. } | X::Cast { arg, .. } | X::AssignCast { arg, .. } => f(arg),
        X::Binary { left, right, .. } | X::NullIf { left, right } => {
            f(left);
            f(right);
        }
        X::And(es) | X::Or(es) | X::Coalesce(es) | X::Func { args: es, .. } => {
            es.iter_mut().for_each(f)
        }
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
/// with an init value numbered from `base`, computed before the first row.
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
                Datum::Text(s) => s.len(),
                Datum::Bytea(b) => b.len(),
                _ => 0,
            };
            *n += heap.div_ceil(std::mem::size_of::<X>());
        }
        children_mut(e, &mut |c| count(c, n));
    }
    let mut n = 0;
    let mut f = |e: &mut X| count(e, &mut n);
    for v in &mut q.init {
        match v {
            InitValue::Subquery(p) => each_expr(p, &mut f),
            InitValue::Expr(e) => f(e),
        }
    }
    each_expr(&mut q.root, &mut f);
    1024 + 2 * n * std::mem::size_of::<X>()
}

fn hoist(q: &mut Query, first: u32) {
    let base = q.init.len();
    let mut extra = Vec::new();
    let mut f = |e: &mut X| hoist_expr(e, first, base, &mut extra);
    for v in &mut q.init {
        if let InitValue::Subquery(p) = v {
            each_expr(p, &mut f);
        }
    }
    each_expr(&mut q.root, &mut f);
    q.init.extend(extra);
}

/// Calls `f` on every expression of `p` and its inputs.
fn each_expr(p: &mut P, f: &mut impl FnMut(&mut X)) {
    let opt = |e: &mut Option<X>, f: &mut dyn FnMut(&mut X)| {
        if let Some(e) = e {
            f(e);
        }
    };
    match p {
        P::Values { rows, .. } => rows.iter_mut().flatten().for_each(&mut *f),
        P::SeqScan { filter, .. } => opt(filter, f),
        P::IndexScan { lo, hi, filter, .. } => {
            for b in lo.iter_mut().chain(hi.iter_mut()) {
                b.values.iter_mut().for_each(&mut *f);
            }
            opt(filter, f);
        }
        P::PkGet { key, filter, .. } => {
            key.iter_mut().for_each(&mut *f);
            opt(filter, f);
        }
        P::Filter { input, predicate } => {
            f(predicate);
            each_expr(input, f);
        }
        P::Project { input, exprs } => {
            exprs.iter_mut().for_each(|(e, _)| f(e));
            each_expr(input, f);
        }
        P::HashAggregate {
            input,
            group_by,
            aggs,
        } => {
            group_by.iter_mut().for_each(|(e, _)| f(e));
            for (a, _) in aggs {
                opt(&mut a.arg, f);
                opt(&mut a.filter, f);
            }
            each_expr(input, f);
        }
        P::Sort { input, keys } => {
            keys.iter_mut().for_each(|k| f(&mut k.expr));
            each_expr(input, f);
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
            source, returning, ..
        }
        | P::Delete {
            source, returning, ..
        } => {
            returning.iter_mut().for_each(|(e, _)| f(e));
            each_expr(source, f);
        }
        P::Update {
            source,
            assignments,
            returning,
            ..
        } => {
            assignments.iter_mut().for_each(|(_, e)| f(e));
            returning.iter_mut().for_each(|(e, _)| f(e));
            each_expr(source, f);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use pscale_exec::scalar::eval::{Env, Init};
    use pscale_exec::types::Datum;

    use super::Slot;
    use crate::ir::Value;
    use crate::types::{INT4, INT8, NUMERIC, SqlType, TEXT};

    fn datum(value: Value, ty: u32) -> Datum {
        let env = Env {
            params: &[],
            init: Init::Values(&[]),
            date_style: Default::default(),
            now: None,
        };
        let slot = Slot {
            loc: 0,
            value: value.clone(),
            ty: SqlType::new(ty),
        };
        slot.datum(&value, &env).expect("converts")
    }

    /// Each value converts to its slot's type, by the fast paths or by evaluation.
    #[test]
    fn values_convert_to_their_slots_type() {
        assert!(matches!(datum(Value::Int(5), INT4), Datum::Int4(5)));
        assert!(matches!(datum(Value::Int(5), INT8), Datum::Int8(5)));
        assert!(matches!(datum(Value::Int(5), NUMERIC), Datum::Numeric(_)));
        assert!(matches!(
            datum(Value::Str("12".into()), INT4),
            Datum::Int4(12)
        ));
        assert!(matches!(
            datum(Value::Str("x".into()), TEXT),
            Datum::Text(_)
        ));
    }

    /// A plan's size grows with its expressions.
    #[test]
    fn a_plan_weighs_its_expressions() {
        let mut c = crate::MemCatalog::new();
        c.apply_ddl("create table t (a int4, b text)").expect("ddl");
        let bytes = |sql: &str| {
            let b = crate::bind_sql(&c, &crate::Settings::default(), sql, &[]).expect("binds");
            super::plan_generic(b, &Default::default())
                .expect("plans")
                .bytes
        };
        let plain = bytes("select a from t");
        let filtered = bytes("select a from t where a + 1 > 2 and a < 9");
        assert!(plain > 1 && filtered > plain, "{filtered} > {plain}");
    }
}
