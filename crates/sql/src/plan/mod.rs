//! The planner: a bound statement to the executor's [`Query`].

mod build;
mod estimate;
mod every;
mod finish;
mod first;
#[cfg(test)]
mod functions_tests;
pub(crate) mod generic;
mod hashkeys;
mod inits;
mod interval;
mod joined;
mod joinorder;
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
#[cfg(test)]
mod rows_tests;
mod scans;
mod semi;
mod sizes;
pub(crate) mod slot;
mod subquery;
#[cfg(test)]
mod tests;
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
mod tests_rewrite;
#[cfg(test)]
mod tests_window;

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{OnConflict, PhysicalPlan as P, Query, TableRef};

use crate::bind::names::Names;
use crate::bind::{Bound, OutputColumn, Statement};
use crate::catalog::TableDef;
use crate::error::{SqlError, SqlResult};
use crate::ir::{ColId, Expr, Rel};
pub(crate) use sizes::{Sizes, tables};

use inits::Init;

pub use build::table_ref;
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
    P::Project { input, exprs }
}

/// Replaces each column of `e` by the one `f` gives.
fn renumber(e: &mut X, f: &dyn Fn(usize) -> usize) {
    if let X::Column(i) = e {
        *i = f(*i);
    }
    generic::children_mut(e, &mut |c| renumber(c, f));
}

fn returning(r: &[(OutputColumn, Expr)], row: &[ColId]) -> SqlResult<Vec<(X, String)>> {
    let low = lower::Lowerer { layout: row };
    r.iter()
        .map(|(c, e)| Ok((low.expr(e)?, c.name.clone())))
        .collect()
}

/// `e` over a row whose columns are `row`.
fn over(e: Option<&Expr>, row: &[ColId]) -> SqlResult<Option<X>> {
    let low = lower::Lowerer { layout: row };
    e.map(|e| low.expr(e)).transpose()
}

/// A relation rewritten for planning: filters pushed down, inner joins reordered.
fn prepare(rel: Rel, (sizes, settings): (&Sizes, &PlanSettings)) -> SqlResult<Rel> {
    let mut rel = pushdown::push(rel);
    sizes.note(&mut rel);
    Ok(joinorder::order(rel, settings.join_order.as_deref()))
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
            join_order: None,
        }
    }
}

/// Plans `bound` under the default settings.
pub fn plan(bound: &Bound) -> SqlResult<Query> {
    plan_with(bound, &PlanSettings::default())
}

/// Plans `bound` under `settings`.
pub fn plan_with(bound: &Bound, settings: &PlanSettings) -> SqlResult<Query> {
    plan_statement(bound.stmt.clone(), bound.next_col, (&bound.sizes, settings))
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

/// Plans `update`, whose rows are joined to those of `beside`, if any.
fn plan_update(
    b: &mut build::Builder,
    update: Statement,
    beside: Option<joined::Beside>,
    written: impl Fn(&TableDef, &[ColId]) -> SqlResult<TableRef>,
) -> SqlResult<P> {
    let Statement::Update {
        table,
        source,
        cols,
        assignments,
        returning: ret,
        row,
        check,
    } = update
    else {
        unreachable!("an update");
    };
    let built = b.rel(&source)?;
    let all = joined::layout(&cols, beside.as_ref());
    let low = lower::Lowerer { layout: &all };
    let assignments = (assignments.iter())
        .map(|(c, e)| Ok((*c, low.expr(e)?)))
        .collect::<SqlResult<_>>()?;
    Ok(P::Update {
        table: written(&table, &cols)?,
        assignments,
        source: Box::new(match beside {
            Some(_) => joined::rows(built, &all)?,
            None => reorder(built, &all)?,
        }),
        returning: returning(&ret, &joined::layout(&row, beside.as_ref()))?,
        check: over(check.as_ref(), &row)?,
        joined: beside.map(|j| j.build(b, &cols)).transpose()?,
    })
}

/// The columns read above calls that give rows, or in no such call.
fn beside_sets(
    stmt: &Statement,
    inits: &mut [Init],
    beside: Option<&joined::Beside>,
) -> std::collections::BTreeSet<ColId> {
    let joined = beside.into_iter().flat_map(|b| &b.cols);
    let mut out: std::collections::BTreeSet<ColId> = joined.map(|(id, _)| *id).collect();
    let source = match stmt {
        Statement::Select { rel, output } => {
            out.extend(output.iter().map(|c| c.id));
            rel
        }
        Statement::Insert {
            source, conflict, ..
        } => {
            out.extend(source.output().into_iter().map(|(id, _)| id));
            // Its scan has all that is read of either row.
            let met = conflict.iter().filter_map(|c| c.update.as_ref());
            met.for_each(|u| {
                if let Statement::Update { source, .. } = &*u.update {
                    out.extend(source.output().into_iter().map(|(id, _)| id));
                    prune::beside_sets(source, &mut out);
                }
            });
            source
        }
        Statement::Update { source, cols, .. } | Statement::Delete { source, cols, .. } => {
            out.extend(cols);
            source
        }
    };
    prune::beside_sets(source, &mut out);
    out.extend(source.output().first().map(|(id, _)| *id));
    for i in inits {
        out.extend(i.output());
        i.rels_mut().for_each(|r| prune::beside_sets(r, &mut out));
    }
    out
}

/// Plans a bound statement it may consume; `next_col` is the first column id it does not use.
pub(crate) fn plan_statement(
    stmt: Statement,
    next_col: ColId,
    by: (&Sizes, &PlanSettings),
) -> SqlResult<Query> {
    plan_named(stmt, next_col, by, None)
}

/// [`plan_statement`], where tables get the aliases that `names` have for their columns.
pub(crate) fn plan_named(
    mut stmt: Statement,
    next_col: ColId,
    by: (&Sizes, &PlanSettings),
    names: Option<&Names>,
) -> SqlResult<Query> {
    let written = |t: &TableDef, cols: &[ColId]| build::named_ref(t, cols, names);
    let mut inits = subquery::Inits::new(next_col);
    let mut beside = joined::Beside::of(&mut stmt, &mut inits);
    subquery::hoist(&mut stmt, &mut inits);
    locks::take_apart_every(source(&mut stmt), &mut inits)?;
    let mut inits = inits.all;
    inits::prepare_all(&mut inits, source(&mut stmt), by)?;
    let recheck = beside.as_mut().and_then(|b| b.recheck.as_mut());
    for rel in recheck.into_iter().chain(do_update(&mut stmt).map(source)) {
        *rel = prepare(std::mem::replace(rel, crate::bind::one_row()), by)?;
    }
    let mut b = build::Builder {
        names,
        needed: prune::needed(&mut stmt, &mut inits, &mut beside),
        beside_sets: beside_sets(&stmt, &mut inits, beside.as_ref()),
        ..build::Builder::default()
    };
    let init = inits.iter().map(|i| b.init(i));
    let mut init = init.collect::<SqlResult<Vec<_>>>()?;
    let root = match stmt {
        Statement::Select { rel, output } => {
            let built = b.rel(&rel)?;
            let ids: Vec<ColId> = output.iter().map(|c| c.id).collect();
            let plan = reorder(built, &ids)?;
            // The client's column names, whatever the node above named them.
            match compose(plan) {
                P::Project { input, exprs } => P::Project {
                    input,
                    exprs: exprs
                        .into_iter()
                        .zip(output)
                        .map(|((e, _), c)| (e, c.name))
                        .collect(),
                },
                plan => P::Project {
                    input: Box::new(plan),
                    exprs: output
                        .into_iter()
                        .enumerate()
                        .map(|(i, c)| (X::Column(i), c.name))
                        .collect(),
                },
            }
        }
        Statement::Insert {
            table,
            source,
            returning: ret,
            row,
            check,
            conflict,
        } => {
            let conflict = conflict.map(|c| {
                let update = c.update.map(|u| {
                    let beside = joined::Beside::met(&u);
                    plan_update(&mut b, *u.update, Some(beside), written)
                });
                let conflict = OnConflict {
                    arbiters: joined::arbiters(&table, &c.arbiters)?,
                    update: update.transpose()?,
                };
                SqlResult::Ok(Box::new(conflict))
            });
            let built = b.rel(&source)?;
            let ids: Vec<ColId> = source.output().iter().map(|(id, _)| *id).collect();
            P::Insert {
                table: written(&table, &row)?,
                columns: (0..table.columns.len()).collect(),
                source: Box::new(reorder(built, &ids)?),
                returning: returning(&ret, &row)?,
                check: over(check.as_ref(), &row)?,
                conflict: conflict.transpose()?,
            }
        }
        update @ Statement::Update { .. } => plan_update(&mut b, update, beside, written)?,
        Statement::Delete {
            table,
            source,
            cols,
            returning: ret,
        } => {
            let built = b.rel(&source)?;
            let all = joined::layout(&cols, beside.as_ref());
            P::Delete {
                table: written(&table, &cols)?,
                source: Box::new(match beside {
                    Some(_) => joined::rows(built, &all)?,
                    None => reorder(built, &all)?,
                }),
                returning: returning(&ret, &all)?,
                joined: beside.map(|j| j.build(&mut b, &cols)).transpose()?,
            }
        }
    };
    let ways = paths::Ways {
        indexes: &b.indexes,
        near: &b.near,
        words: &b.words,
    };
    let mut root = root;
    let folding = pscale_exec::expr::Folding::default();
    for p in init.iter_mut().flat_map(|v| v.plans_mut()) {
        finish::finish(p, &folding)?;
        let empty = P::Values {
            schema: Vec::new(),
            rows: Vec::new(),
        };
        *p = paths::choose(std::mem::replace(p, empty), ways, by.1);
        quals::order_quals(p);
    }
    finish::finish(&mut root, &folding)?;
    let mut root = paths::choose(root, ways, by.1);
    let looked_at = match &mut root {
        P::Update { joined, .. } | P::Delete { joined, .. } => joined::recheck(joined),
        P::Insert { conflict, .. } => joined::do_update(conflict),
        _ => None,
    };
    if let Some(p) = looked_at {
        *p = paths::choose(p.clone(), ways, by.1);
    }
    quals::order_quals(&mut root);
    Ok(Query { init, root })
}
