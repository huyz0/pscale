//! The planner: a bound statement to the executor's [`Query`].

mod build;
mod finish;
mod lower;
mod subquery;

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{PhysicalPlan as P, Query};

use crate::bind::{Bound, OutputColumn, Statement};
use crate::error::{SqlError, SqlResult};
use crate::ir::{ColId, Expr};

pub use lower::from_exec;

/// `built`'s columns `want`, in that order (the node itself when they already are).
fn reorder(built: build::Built, want: &[ColId]) -> SqlResult<P> {
    if built.layout == want {
        return Ok(built.plan);
    }
    let exprs = want
        .iter()
        .map(|id| {
            let i = built.layout.iter().position(|c| c == id).ok_or_else(|| {
                SqlError::internal("a column the statement needs is not produced")
            })?;
            Ok((X::Column(i), format!("c{id}")))
        })
        .collect::<SqlResult<_>>()?;
    Ok(P::Project {
        input: Box::new(built.plan),
        exprs,
    })
}

fn returning(r: &[(OutputColumn, Expr)], row: &[ColId]) -> SqlResult<Vec<(X, String)>> {
    let low = lower::Lowerer { layout: row };
    r.iter()
        .map(|(c, e)| Ok((low.expr(e)?, c.name.clone())))
        .collect()
}

/// The statement's relations rewritten: subquery tests into semi and anti joins.
fn rewrite(stmt: Statement) -> SqlResult<Statement> {
    Ok(match stmt {
        Statement::Select { rel, output } => Statement::Select {
            rel: subquery::semi_joins(rel)?,
            output,
        },
        Statement::Insert {
            table,
            source,
            returning,
            row,
        } => Statement::Insert {
            table,
            source: subquery::semi_joins(source)?,
            returning,
            row,
        },
        Statement::Update {
            table,
            source,
            cols,
            assignments,
            returning,
            row,
        } => Statement::Update {
            table,
            source: subquery::semi_joins(source)?,
            cols,
            assignments,
            returning,
            row,
        },
        Statement::Delete {
            table,
            source,
            cols,
            returning,
        } => Statement::Delete {
            table,
            source: subquery::semi_joins(source)?,
            cols,
            returning,
        },
    })
}

/// Plans `bound`.
pub fn plan(bound: &Bound) -> SqlResult<Query> {
    let mut stmt = bound.stmt.clone();
    let mut inits = Vec::new();
    subquery::hoist(&mut stmt, &mut inits);
    stmt = rewrite(stmt)?;
    let mut b = build::Builder::default();
    for r in &inits {
        let r = subquery::semi_joins(r.clone())?;
        let built = b.rel(&r)?;
        let first = r.output().first().map(|(id, _)| *id);
        let plan = reorder(built, &first.into_iter().collect::<Vec<_>>())?;
        b.init
            .push(pscale_exec::plan::InitValue::Subquery(Box::new(plan)));
    }
    let root = match &stmt {
        Statement::Select { rel, output } => {
            let built = b.rel(rel)?;
            let ids: Vec<ColId> = output.iter().map(|c| c.id).collect();
            let layout = built.layout.clone();
            let plan = reorder(built, &ids)?;
            // The client's column names, whatever the node above named them.
            match plan {
                P::Project { input, exprs } if layout != ids => P::Project {
                    input,
                    exprs: exprs
                        .into_iter()
                        .zip(output)
                        .map(|((e, _), c)| (e, c.name.clone()))
                        .collect(),
                },
                plan => P::Project {
                    input: Box::new(plan),
                    exprs: output
                        .iter()
                        .enumerate()
                        .map(|(i, c)| (X::Column(i), c.name.clone()))
                        .collect(),
                },
            }
        }
        Statement::Insert {
            table,
            source,
            returning: ret,
            row,
        } => {
            let built = b.rel(source)?;
            let ids: Vec<ColId> = source.output().iter().map(|(id, _)| *id).collect();
            P::Insert {
                table: build::table_ref(table)?,
                columns: (0..table.columns.len()).collect(),
                source: Box::new(reorder(built, &ids)?),
                returning: returning(ret, row)?,
            }
        }
        Statement::Update {
            table,
            source,
            cols,
            assignments,
            returning: ret,
            row,
        } => {
            let built = b.rel(source)?;
            let low = lower::Lowerer { layout: cols };
            let assignments = assignments
                .iter()
                .map(|(c, e)| Ok((*c, low.expr(e)?)))
                .collect::<SqlResult<_>>()?;
            P::Update {
                table: build::table_ref(table)?,
                assignments,
                source: Box::new(reorder(built, cols)?),
                returning: returning(ret, row)?,
            }
        }
        Statement::Delete {
            table,
            source,
            cols,
            returning: ret,
        } => {
            let built = b.rel(source)?;
            P::Delete {
                table: build::table_ref(table)?,
                source: Box::new(reorder(built, cols)?),
                returning: returning(ret, cols)?,
            }
        }
    };
    let mut root = root;
    let mut init = b.init;
    for v in &mut init {
        if let pscale_exec::plan::InitValue::Subquery(p) = v {
            finish::finish(p)?;
        }
    }
    finish::finish(&mut root)?;
    Ok(Query { init, root })
}
