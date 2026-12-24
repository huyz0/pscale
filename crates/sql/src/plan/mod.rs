//! The planner: a bound statement to the executor's [`Query`].

mod build;
mod estimate;
mod finish;
#[cfg(test)]
mod functions_tests;
pub(crate) mod generic;
mod hashkeys;
mod interval;
mod joinorder;
mod keyed;
pub(crate) mod lower;
mod lower_array;
mod nearest;
mod operator;
mod order;
mod paths;
mod probes;
pub mod program;
mod prune;
mod pushdown;
mod quals;
#[cfg(test)]
mod rows_tests;
mod scans;
mod sizes;
mod slot;
mod subquery;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_keyed;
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

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{PhysicalPlan as P, Query};

use crate::bind::{Bound, OutputColumn, Statement};
use crate::error::{SqlError, SqlResult};
use crate::ir::{ColId, Expr, Rel};
pub(crate) use sizes::{Sizes, tables};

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

/// The statement's relations rewritten: subquery tests into semi and anti joins.
/// A relation rewritten for planning: subquery tests into semi and anti joins, filters pushed
/// down, inner joins reordered.
fn prepare(rel: Rel, (sizes, settings): (&Sizes, &PlanSettings)) -> SqlResult<Rel> {
    let mut rel = pushdown::push(subquery::semi_joins(rel)?);
    sizes.note(&mut rel);
    Ok(joinorder::order(rel, settings.join_order.as_deref()))
}

fn rewrite(stmt: Statement, by: (&Sizes, &PlanSettings)) -> SqlResult<Statement> {
    Ok(match stmt {
        Statement::Select { rel, output } => Statement::Select {
            rel: prepare(rel, by)?,
            output,
        },
        Statement::Insert {
            table,
            source,
            returning,
            row,
            check,
        } => Statement::Insert {
            table,
            source: prepare(source, by)?,
            returning,
            row,
            check,
        },
        Statement::Update {
            table,
            source,
            cols,
            assignments,
            returning,
            row,
            check,
        } => Statement::Update {
            table,
            source: prepare(source, by)?,
            cols,
            assignments,
            returning,
            row,
            check,
        },
        Statement::Delete {
            table,
            source,
            cols,
            returning,
        } => Statement::Delete {
            table,
            source: prepare(source, by)?,
            cols,
            returning,
        },
    })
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

/// The columns read above calls that give rows, or in no such call.
fn beside_sets(stmt: &Statement, inits: &[Rel]) -> std::collections::BTreeSet<ColId> {
    let mut out = std::collections::BTreeSet::new();
    let source = match stmt {
        Statement::Select { rel, output } => {
            out.extend(output.iter().map(|c| c.id));
            rel
        }
        Statement::Insert { source, .. } => {
            out.extend(source.output().into_iter().map(|(id, _)| id));
            source
        }
        Statement::Update { source, cols, .. } | Statement::Delete { source, cols, .. } => {
            out.extend(cols);
            source
        }
    };
    for r in inits.iter().chain([source]) {
        prune::beside_sets(r, &mut out);
        out.extend(r.output().first().map(|(id, _)| *id));
    }
    out
}

/// Plans a bound statement it may consume; `next_col` is the first column id it does not use.
pub(crate) fn plan_statement(
    mut stmt: Statement,
    next_col: ColId,
    by: (&Sizes, &PlanSettings),
) -> SqlResult<Query> {
    let mut inits = Vec::new();
    subquery::hoist(
        &mut stmt,
        &mut subquery::Inits {
            rels: &mut inits,
            next_col,
        },
    );
    stmt = rewrite(stmt, by)?;
    for r in &mut inits {
        let taken = std::mem::replace(r, crate::bind::one_row());
        *r = prepare(taken, by)?;
    }
    let mut b = build::Builder {
        needed: prune::needed(&mut stmt, &mut inits),
        beside_sets: beside_sets(&stmt, &inits),
        ..build::Builder::default()
    };
    for r in &inits {
        let built = b.rel(r)?;
        let first = r.output().first().map(|(id, _)| *id);
        let plan = reorder(built, &first.into_iter().collect::<Vec<_>>())?;
        b.init
            .push(pscale_exec::plan::InitValue::Subquery(Box::new(plan)));
    }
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
        } => {
            let built = b.rel(&source)?;
            let ids: Vec<ColId> = source.output().iter().map(|(id, _)| *id).collect();
            P::Insert {
                table: build::table_ref(&table)?,
                columns: (0..table.columns.len()).collect(),
                source: Box::new(reorder(built, &ids)?),
                returning: returning(&ret, &row)?,
                check: over(check.as_ref(), &row)?,
            }
        }
        Statement::Update {
            table,
            source,
            cols,
            assignments,
            returning: ret,
            row,
            check,
        } => {
            let built = b.rel(&source)?;
            let low = lower::Lowerer { layout: &cols };
            let assignments = assignments
                .iter()
                .map(|(c, e)| Ok((*c, low.expr(e)?)))
                .collect::<SqlResult<_>>()?;
            P::Update {
                table: build::table_ref(&table)?,
                assignments,
                source: Box::new(reorder(built, &cols)?),
                returning: returning(&ret, &row)?,
                check: over(check.as_ref(), &row)?,
            }
        }
        Statement::Delete {
            table,
            source,
            cols,
            returning: ret,
        } => {
            let built = b.rel(&source)?;
            P::Delete {
                table: build::table_ref(&table)?,
                source: Box::new(reorder(built, &cols)?),
                returning: returning(&ret, &cols)?,
            }
        }
    };
    let mut root = root;
    let (ways, mut init) = ((b.indexes, b.near), b.init);
    let folding = pscale_exec::expr::Folding::default();
    for v in &mut init {
        if let pscale_exec::plan::InitValue::Subquery(p) = v {
            finish::finish(p, &folding)?;
            let empty = P::Values {
                schema: Vec::new(),
                rows: Vec::new(),
            };
            **p = paths::choose(std::mem::replace(p, empty), &ways, by.1);
            quals::order_quals(p);
        }
    }
    finish::finish(&mut root, &folding)?;
    let mut root = paths::choose(root, &ways, by.1);
    quals::order_quals(&mut root);
    Ok(Query { init, root })
}
