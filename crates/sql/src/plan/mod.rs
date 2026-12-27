//! The planner: a bound statement to the executor's [`Query`].

mod advise;
mod beside;
mod build;
mod choice;
mod estimate;
mod every;
mod fields;
mod finish;
mod first;
mod full;
#[cfg(test)]
mod functions_tests;
mod gather;
pub(crate) mod generic;
mod hashkeys;
mod implied;
mod inits;
mod interval;
mod joincond;
mod joincost;
mod joined;
mod joinorder;
mod jointree;
mod keyed;
mod lateral;
mod locks;
pub(crate) mod lower;
mod lower_agg;
mod lower_array;
mod lower_window;
pub(crate) mod matching;
mod members;
mod nearest;
pub(crate) mod operator;
mod order;
mod paths;
mod probes;
pub mod program;
mod prune;
mod pushdown;
pub(crate) use pushdown::push;
mod quals;
mod ranking;
#[cfg(test)]
mod rows_tests;
mod scans;
mod semi;
mod sizes;
pub(crate) mod slot;
mod statement;
mod subquery;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_advise;
#[cfg(test)]
mod tests_beside;
#[cfg(test)]
mod tests_gather;
#[cfg(test)]
mod tests_implied;
#[cfg(test)]
mod tests_joined;
#[cfg(test)]
mod tests_keyed;
#[cfg(test)]
mod tests_long;
#[cfg(test)]
mod tests_matching;
#[cfg(test)]
mod tests_nearest;
#[cfg(test)]
mod tests_order;
#[cfg(test)]
mod tests_paths;
#[cfg(test)]
mod tests_probes;
#[cfg(test)]
mod tests_ranked;
#[cfg(test)]
mod tests_rewrite;
#[cfg(test)]
mod tests_window;
#[cfg(test)]
mod tests_with;

use pscale_exec::expr::Expr as X;
use std::collections::BTreeSet;

use pscale_exec::plan::{PhysicalPlan as P, Query};

use crate::bind::names::Names;
use crate::bind::{Bound, Statement};
use crate::error::{SqlError, SqlResult};
use crate::feedback::Notes;
use crate::ir::{ColId, Rel};
pub(crate) use sizes::{Sizes, lacked, tables};

use inits::Init;
use program::Views;

pub use advise::advise;
pub use build::table_ref;
pub(crate) use estimate::rows_of;
pub(crate) use generic::plan_for;
pub use generic::{Generic, plan_generic};
pub(crate) use interval::interval_literal;
pub use lower::from_exec;
pub use program::Program;
pub use slot::Slot;
pub(crate) use slot::literals;

/// `built`, which must produce exactly the columns `want` in that order: every statement's
/// relation ends in the projection that orders them.
fn reorder(built: build::Built, want: &[ColId]) -> SqlResult<P> {
    if built.layout != want {
        return Err(SqlError::internal(
            "the plan's columns are not the statement's",
        ));
    }
    Ok(built.plan)
}

/// Whether an expression of `inner`'s that differs from call to call would be computed other than
/// once a row, or in another order than theirs, if `outer`, which only picks from them, computed it.
fn draws_apart(inner: &P, outer: &[(X, String)]) -> bool {
    let P::Project { exprs, .. } = inner else {
        return false;
    };
    let is_drawn = |&i: &usize| exprs.get(i).is_some_and(|(e, _)| e.is_volatile());
    let drawn = (0..exprs.len()).filter(is_drawn);
    let read = outer.iter().filter_map(|(e, _)| match e {
        X::Column(i) => Some(*i),
        _ => None,
    });
    !drawn.eq(read.filter(is_drawn))
}

/// A projection of bare columns over another projection, as the one projection it amounts to.
fn compose(p: P) -> P {
    match p {
        P::Project { input, exprs }
            if matches!(*input, P::Project { .. })
                && exprs.iter().all(|(e, _)| matches!(e, X::Column(_)))
                && !draws_apart(&input, &exprs) =>
        {
            let P::Project {
                input: inner,
                exprs: inner_exprs,
            } = *input
            else {
                unreachable!("matched above")
            };
            // An inner expression read once moves to the outer one; one read more is cloned.
            let mut reads = vec![0u32; inner_exprs.len()];
            for (e, _) in &exprs {
                if let X::Column(i) = e {
                    reads[*i] += 1;
                }
            }
            let mut inner_exprs: Vec<Option<X>> =
                inner_exprs.into_iter().map(|(e, _)| Some(e)).collect();
            let exprs = exprs
                .into_iter()
                .map(|(e, n)| match e {
                    X::Column(i) => {
                        reads[i] -= 1;
                        let x = if reads[i] == 0 {
                            inner_exprs[i].take()
                        } else {
                            inner_exprs[i].clone()
                        };
                        (x.expect("each read is counted"), n)
                    }
                    e => (e, n),
                })
                .collect();
            P::Project {
                input: inner,
                exprs,
            }
        }
        p => p,
    }
}

/// `exprs` over `p`: read through `p`'s own projection where that only picks columns.
pub(crate) fn compose_over(p: P, mut exprs: Vec<(X, String)>) -> P {
    let input = match p {
        P::Project {
            input,
            exprs: inner,
        } if inner.iter().all(|(e, _)| matches!(e, X::Column(_))) => {
            for (e, _) in &mut exprs {
                renumber(e, &|i| match &inner[i].0 {
                    X::Column(c) => *c,
                    _ => i,
                });
            }
            input
        }
        p => Box::new(p),
    };
    choice::over(input, exprs)
}

/// Replaces each column of `e` by the one `f` gives.
fn renumber(e: &mut X, f: &dyn Fn(usize) -> usize) {
    if let X::Column(i) = e {
        *i = f(*i);
    }
    generic::children_mut(e, &mut |c| renumber(c, f));
}

/// A relation rewritten for planning: filters pushed down, inner joins reordered.
fn prepare(rel: Rel, by: By<'_>) -> SqlResult<Rel> {
    let mut rel = pushdown::push(rel);
    fields::read(&mut rel);
    by.sizes.note(&mut rel);
    let force = by.settings.join_order.as_deref();
    Ok(joinorder::order(rel, force, by.notes))
}

/// What the statement reads its rows from.
fn source(stmt: &mut Statement) -> &mut Rel {
    match stmt {
        Statement::Select { rel: source, .. }
        | Statement::Insert { source, .. }
        | Statement::Update { source, .. }
        | Statement::Delete { source, .. } => source,
    }
}

/// The planner's `enable_*` settings. As in Postgres, turning a path off makes it a last
/// resort, not impossible: a plan that has no other way still uses it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanSettings {
    /// `enable_indexscan`: primary-key gets and index ranges.
    pub indexscan: bool,
    /// `enable_seqscan`: whole-table scans.
    pub seqscan: bool,
    /// `enable_hashjoin`.
    pub hashjoin: bool,
    /// `enable_nestloop`.
    pub nestloop: bool,
    /// `pscale.fragments`: pieces of a plan run where the rows of their tables are.
    pub fragments: bool,
    /// `pscale.plan_feedback`: joins are ordered by what filters and joins kept when queries ran.
    pub feedback: bool,
    /// A fixed left-deep order for every inner-join tree of exactly this many relations, by
    /// their position in the query; for plan forcing in tests.
    pub join_order: Option<Vec<usize>>,
}

impl Default for PlanSettings {
    fn default() -> Self {
        PlanSettings {
            indexscan: true,
            seqscan: true,
            hashjoin: true,
            nestloop: true,
            fragments: true,
            feedback: true,
            join_order: None,
        }
    }
}

/// What a statement is planned by.
#[derive(Clone, Copy)]
pub(crate) struct By<'a> {
    pub sizes: &'a Sizes,
    pub settings: &'a PlanSettings,
    /// What was counted, and what the plan is to count.
    pub notes: Option<&'a Notes>,
}

impl<'a> By<'a> {
    pub(crate) fn new(bound: &'a Bound, settings: &'a PlanSettings) -> By<'a> {
        By {
            sizes: &bound.sizes,
            settings,
            notes: None,
        }
    }
}

/// Plans `bound` under the default settings.
pub fn plan(bound: &Bound) -> SqlResult<Query> {
    plan_with(bound, &PlanSettings::default())
}

/// Plans `bound` under `settings`.
pub fn plan_with(bound: &Bound, settings: &PlanSettings) -> SqlResult<Query> {
    let by = By::new(bound, settings);
    Ok(plan_statement(bound.stmt.clone(), bound.next_col, by)?.0)
}

/// The `UPDATE` of an `ON CONFLICT`.
pub(crate) fn do_update(stmt: &mut Statement) -> Option<&mut Statement> {
    match stmt {
        Statement::Insert { conflict, .. } => {
            let update = conflict.as_mut().and_then(|c| c.update.as_mut());
            update.map(|u| &mut *u.update)
        }
        _ => None,
    }
}

/// Plans a bound statement it may consume; `next_col` is the first column id it does not use.
pub(crate) fn plan_statement(
    stmt: Statement,
    next_col: ColId,
    by: By<'_>,
) -> SqlResult<(Query, Views)> {
    plan_named(stmt, next_col, by, None)
}

/// [`plan_statement`], where tables get the aliases that `names` have for their columns.
pub(crate) fn plan_named(
    mut stmt: Statement,
    next_col: ColId,
    by: By<'_>,
    names: Option<&Names>,
) -> SqlResult<(Query, Views)> {
    let mut inits = subquery::Inits::new(next_col);
    let mut beside = joined::Beside::of(&mut stmt, &mut inits);
    subquery::hoist(&mut stmt, &mut inits);
    locks::take_apart_every(source(&mut stmt), &mut inits)?;
    let mut inits = inits.all;
    inits::prepare_all(&mut inits, source(&mut stmt), by)?;
    let recheck = beside.as_mut().and_then(|b| b.recheck.as_mut());
    for rel in recheck.into_iter().chain(do_update(&mut stmt).map(source)) {
        // Their rows are those of one row, not of the statement.
        let by = By { notes: None, ..by };
        *rel = prepare(std::mem::replace(rel, crate::bind::one_row()), by)?;
    }
    let needed = prune::needed(&mut stmt, &mut inits, &mut beside);
    let mut sets = BTreeSet::new();
    statement::beside_sets(&stmt, beside.as_ref(), &mut sets);
    for i in &mut inits {
        sets.extend(i.output());
        match i {
            Init::Write(w) => statement::beside_sets(&w.stmt, w.beside.as_ref(), &mut sets),
            i => i.rels_mut().for_each(|r| prune::beside_sets(r, &mut sets)),
        }
    }
    let mut b = build::Builder {
        names,
        needed,
        notes: by.notes,
        beside_sets: sets,
        ..build::Builder::default()
    };
    let mut views = Views::default();
    views.add(None, &stmt);
    for (i, init) in inits.iter().enumerate() {
        if let Init::Write(w) = init {
            views.add(Some(i), &w.stmt);
        }
    }
    let init = inits.iter().map(|i| b.init(i));
    let mut init = init.collect::<SqlResult<Vec<_>>>()?;
    let mut root = statement::root(&mut b, stmt, beside.as_ref())?;
    let ways = paths::Ways {
        indexes: &b.indexes,
        near: &b.near,
        words: &b.words,
    };
    let folding = pscale_exec::expr::Folding::default();
    let choose = |p: &mut P| {
        *p = paths::choose(std::mem::replace(p, gather::nothing()), ways, by.settings);
    };
    let plans = init.iter_mut().flat_map(|v| v.plans_mut());
    for p in plans.chain([&mut root]) {
        finish::finish(p, &folding)?;
        choose(p);
        let looked_at = match p {
            P::Update { joined, .. } | P::Delete { joined, .. } => joined::recheck(joined),
            P::Insert { conflict, .. } => joined::do_update(conflict),
            _ => None,
        };
        looked_at.into_iter().for_each(choose);
        quals::order_quals(p);
    }
    if by.settings.fragments {
        gather::gather(&mut root, &mut init, &b.places);
    }
    Ok((Query { init, root }, views))
}
