//! `UPDATE ... FROM` and `DELETE ... USING`: what their rows have beside the table's, and how a
//! row that changed since it was joined is looked at again.

use std::collections::BTreeSet;
use std::sync::Arc;

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{Joined, PhysicalPlan as P};

use super::build::{Builder, Built};
use super::compose_over;
use super::inits::fields;
use super::program::{BESIDE_ROW, CHANGED_ROW};
use super::subquery::{self, Inits};
use crate::bind::Statement;
use crate::catalog::{ColumnDef, TableDef};
use crate::error::{SqlError, SqlResult};
use crate::ir::{ColId, Expr, JoinKind, Rel};
use crate::types::SqlType;

/// Of a write whose rows are joined to others.
pub(super) struct Beside {
    /// The columns of the others that are read once a row is found.
    pub cols: Vec<(ColId, SqlType)>,
    /// The condition over a row that changed and the values of `cols`, as the source has it. The
    /// others' rows stay those that the row was joined to (`EvalPlanQual`).
    pub recheck: Rel,
}

impl Beside {
    /// That of `stmt` as it was written, before its subqueries are hoisted. Those in its condition
    /// that are values are hoisted here, so that both read the same; the tests that become joins
    /// are the condition's of each.
    pub fn of(stmt: &mut Statement, init: &mut Inits) -> Option<Beside> {
        let source = match stmt {
            Statement::Update { source, .. } | Statement::Delete { source, .. } => source,
            _ => return None,
        };
        while matches!(source, Rel::With { .. }) {
            subquery::hoist_with(source, init);
        }
        if let Rel::Filter { input, pred } = source
            && matches!(**input, Rel::Join { .. })
        {
            subquery::hoist_values(pred, input, init);
        }
        let mut beside = Self::written(stmt)?;
        subquery::hoist_rel(&mut beside.recheck, init);
        Some(beside)
    }

    fn written(stmt: &Statement) -> Option<Beside> {
        let (table, source, cols, returning) = match stmt {
            Statement::Update {
                table,
                source,
                cols,
                returning,
                ..
            }
            | Statement::Delete {
                table,
                source,
                cols,
                returning,
            } => (table, source, cols, returning),
            _ => return None,
        };
        let (rows, pred) = match source {
            Rel::Filter { input, pred } => (&**input, Some(pred)),
            rows => (rows, None),
        };
        let Rel::Join { right, .. } = rows else {
            return None;
        };
        let mut read = Vec::new();
        if let Statement::Update { assignments, .. } = stmt {
            assignments.iter().for_each(|(_, e)| e.columns(&mut read));
        }
        returning.iter().for_each(|(_, e)| e.columns(&mut read));
        pred.iter().for_each(|e| e.columns(&mut read));
        let read: BTreeSet<ColId> = read.into_iter().collect();
        let mut beside = right.output();
        beside.retain(|(id, _)| read.contains(id));
        let (ids, columns) = beside.iter().map(|(id, ty)| (*id, column(*ty))).unzip();
        let changed = TableDef {
            id: CHANGED_ROW,
            primary_key: None,
            indexes: Vec::new(),
            searches: Vec::new(),
            rows: Some(1.0),
            ..(**table).clone()
        };
        let others = TableDef {
            id: BESIDE_ROW,
            columns,
            ..changed.clone()
        };
        Some(Beside {
            recheck: over(pred, scan(changed, cols.clone()), scan(others, ids)),
            cols: beside,
        })
    }

    /// Its plan, over the table's columns `cols` and its own.
    pub fn build(&self, b: &mut Builder, cols: &[ColId]) -> SqlResult<Box<Joined>> {
        Ok(Box::new(Joined {
            columns: fields(&self.cols)?,
            recheck: rows(b.rel(&self.recheck)?, &layout(cols, Some(self)))?,
        }))
    }
}

/// The columns `want` of `built`, in that order. A join gives those that its condition alone reads
/// too, and its sides' in the order it was planned in.
pub(super) fn rows(built: Built, want: &[ColId]) -> SqlResult<P> {
    if built.layout == want {
        return Ok(built.plan);
    }
    let at = |id: &ColId| built.layout.iter().position(|b| b == id);
    let picked = want
        .iter()
        .map(|id| Some((X::Column(at(id)?), String::new())));
    let picked: Option<Vec<_>> = picked.collect();
    let picked = picked.ok_or_else(|| SqlError::internal("a joined write lacks a column"))?;
    Ok(compose_over(built.plan, picked))
}

/// `cols` and then those of `beside`.
pub(super) fn layout(cols: &[ColId], beside: Option<&Beside>) -> Vec<ColId> {
    let others = beside.into_iter().flat_map(|b| &b.cols);
    cols.iter()
        .copied()
        .chain(others.map(|(id, _)| *id))
        .collect()
}

fn over(pred: Option<&Expr>, left: Rel, right: Rel) -> Rel {
    let rows = Rel::Join {
        kind: JoinKind::Inner,
        left: Box::new(left),
        right: Box::new(right),
        on: None,
    };
    match pred {
        Some(pred) => Rel::Filter {
            input: Box::new(rows),
            pred: pred.clone(),
        },
        None => rows,
    }
}

fn scan(table: TableDef, cols: Vec<ColId>) -> Rel {
    Rel::Scan {
        table: Arc::new(table),
        cols,
    }
}

fn column(ty: SqlType) -> ColumnDef {
    ColumnDef {
        name: "".into(),
        ty,
        not_null: false,
        default: None,
        identity: None,
        stats: None,
    }
}

/// The plan in `joined`, if there is one.
pub(super) fn recheck(joined: &mut Option<Box<Joined>>) -> Option<&mut P> {
    joined.as_mut().map(|j| &mut j.recheck)
}
