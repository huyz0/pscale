//! `UPDATE ... FROM` and `DELETE ... USING`: what their rows have beside the table's, and how a
//! row that changed since it was joined is looked at again.

use std::collections::BTreeSet;
use std::sync::Arc;

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{Joined, OnConflict, PhysicalPlan as P};

use super::build::{Builder, Built};
use super::compose_over;
use super::inits::fields;
use super::program::{BESIDE_ROW, CHANGED_ROW};
use super::subquery::{self, Inits};
use crate::bind::{Arbiters, DoUpdate, Merge, Statement};
use crate::catalog::{ColumnDef, TableDef};
use crate::division::Place;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, JoinKind, Rel};
use crate::types::SqlType;

/// Of a write whose rows are joined to others.
pub(super) struct Beside {
    /// The columns of the others that are read once a row is found.
    pub cols: Vec<(ColId, SqlType)>,
    /// The condition over a row that changed and the values of `cols`, as the source has it. The
    /// others' rows stay those that the row was joined to (`EvalPlanQual`).
    pub recheck: Option<Rel>,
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
        if let Some(merge) = merge_of(stmt) {
            return Self::merged(stmt, &merge, init);
        }
        let source = match stmt {
            Statement::Update { source, .. } | Statement::Delete { source, .. } => source,
            _ => return None,
        };
        if let Rel::Filter { input, pred } = source
            && matches!(**input, Rel::Join { .. })
        {
            subquery::hoist_values(pred, input, init);
        }
        let mut beside = Self::written(stmt)?;
        if let Some(r) = &mut beside.recheck {
            subquery::hoist_rel(r, init);
        }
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
        let ids = beside.iter().map(|(id, _)| *id).collect();
        let (changed, others) = one_row_each(table, cols, (&beside, ids));
        Some(Beside {
            recheck: Some(over(pred, changed, others)),
            cols: beside,
        })
    }

    /// That of a `MERGE`: the numbers in its source's last column are beside its rows too. Its source is
    /// a join, whose left side is the table, with the numbers computed above; the recheck is the same
    /// over a row or none of either side, and may give two rows, one for each.
    fn merged(stmt: &mut Statement, merge: &Merge, init: &mut Inits) -> Option<Beside> {
        let Statement::Update {
            table,
            source: Rel::Project { input, exprs },
            cols,
            assignments,
            returning,
            ..
        } = stmt
        else {
            return None;
        };
        if !matches!(**input, Rel::Join { .. }) {
            // It only inserts: nothing is found that may have changed.
            let mut read = Vec::new();
            assignments.iter().for_each(|(_, e)| e.columns(&mut read));
            returning.iter().for_each(|(_, e)| e.columns(&mut read));
            let mut beside: Vec<_> = exprs.iter().map(|(id, e)| (*id, e.ty())).collect();
            beside
                .retain(|(id, _)| *id == merge.action || (read.contains(id) && !cols.contains(id)));
            return Some(Beside {
                cols: beside,
                recheck: None,
            });
        }
        let Rel::Join {
            kind,
            left,
            right,
            on,
        } = &mut **input
        else {
            return None;
        };
        let (number, numbered) = exprs.last_mut()?;
        let number = *number;
        subquery::hoist_expr(numbered, init);
        on.iter_mut().for_each(|e| subquery::hoist_expr(e, init));
        if let Rel::Filter { pred, .. } = &mut **left {
            subquery::hoist_expr(pred, init);
        }
        let mut read = Vec::new();
        assignments.iter().for_each(|(_, e)| e.columns(&mut read));
        returning.iter().for_each(|(_, e)| e.columns(&mut read));
        on.iter().for_each(|e| e.columns(&mut read));
        numbered.columns(&mut read);
        let read: BTreeSet<ColId> = read.into_iter().collect();
        let mut beside = right.output();
        beside.retain(|(id, _)| read.contains(id) || merge.from == Some(*id));
        beside.push((number, numbered.ty()));
        // The number that the row had is not read.
        let ids = { beside.iter() }.map(|(id, _)| match *id == number {
            true => init.new_col(),
            false => *id,
        });
        let (mut changed, others) = one_row_each(table, cols, (&beside, ids.collect()));
        if let Rel::Filter { pred, .. } = &**left {
            changed = Rel::Filter {
                input: Box::new(changed),
                pred: pred.clone(),
            };
        }
        let joined = Rel::Join {
            kind: *kind,
            left: Box::new(changed),
            right: Box::new(others),
            on: on.clone(),
        };
        let given = joined.output();
        let mut exprs = exprs.clone();
        exprs.retain(|(id, _)| *id == number || given.iter().any(|(g, _)| g == id));
        Some(Beside {
            recheck: Some(Rel::Project {
                input: Box::new(joined),
                exprs,
            }),
            cols: beside,
        })
    }

    /// That of the rows that `update` changes.
    pub fn met(update: &DoUpdate) -> Beside {
        let Statement::Update {
            source,
            assignments,
            ..
        } = &*update.update
        else {
            unreachable!("an update");
        };
        let mut read = Vec::new();
        assignments.iter().for_each(|(_, e)| e.columns(&mut read));
        let read: BTreeSet<ColId> = read.into_iter().chain([update.place]).collect();
        let beside: BTreeSet<ColId> = update.beside().filter(|c| read.contains(c)).collect();
        let mut cols = source.output();
        cols.retain(|(id, _)| beside.contains(id));
        Beside {
            cols,
            recheck: None,
        }
    }

    /// Its plan, over the table's columns `cols` and its own.
    pub fn build(&self, b: &mut Builder, cols: &[ColId]) -> SqlResult<Box<Joined>> {
        let recheck = self.recheck.as_ref();
        let recheck = recheck.map(|r| rows(b.rel(r)?, &layout(cols, Some(self))));
        Ok(Box::new(Joined {
            columns: fields(&self.cols)?,
            recheck: recheck.transpose()?,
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

/// Scans of the changed row of `table`, whose columns are `cols`, and of the values of `beside` that it
/// was joined to, whose columns get `ids`.
fn one_row_each(
    table: &TableDef,
    cols: &[ColId],
    (beside, ids): (&[(ColId, SqlType)], Vec<ColId>),
) -> (Rel, Rel) {
    let changed = TableDef {
        id: CHANGED_ROW,
        primary_key: None,
        indexes: Vec::new(),
        searches: Vec::new(),
        rows: Some(1.0),
        divided: None,
        place: Place::Home,
        ..table.clone()
    };
    let others = TableDef {
        id: BESIDE_ROW,
        columns: beside.iter().map(|(_, ty)| column(*ty)).collect(),
        ..changed.clone()
    };
    (scan(changed, cols.to_vec()), scan(others, ids))
}

fn merge_of(stmt: &Statement) -> Option<Merge> {
    match stmt {
        Statement::Update { merge, .. } => merge.clone(),
        _ => None,
    }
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
        old_nulls: false,
        stats: None,
    }
}

/// The plan in `joined`, if there is one.
pub(super) fn recheck(joined: &mut Option<Box<Joined>>) -> Option<&mut P> {
    joined.as_mut().and_then(|j| j.recheck.as_mut())
}

/// The `UPDATE` in `conflict`, if there is one.
pub(super) fn do_update(conflict: &mut Option<Box<OnConflict>>) -> Option<&mut P> {
    conflict.as_mut().and_then(|c| c.update.as_mut())
}

/// `infer_arbiter_indexes`: the unique indexes of `table` that decide, 0 for its primary key.
pub(super) fn arbiters(table: &TableDef, of: &Arbiters) -> SqlResult<Option<Vec<u32>>> {
    let columns = match of {
        Arbiters::All => return Ok(None),
        Arbiters::NoIndex => {
            let e = "constraint in ON CONFLICT clause has no associated index";
            return Err(SqlError::new(SqlState::WRONG_OBJECT_TYPE, e));
        }
        Arbiters::Of(columns) => columns,
    };
    let is = |key: &[usize]| {
        columns.iter().all(|c| key.contains(c)) && key.iter().all(|c| columns.contains(c))
    };
    let primary = table.primary_key.iter().filter(|k| is(k)).map(|_| 0);
    let unique = table.indexes.iter().filter(|i| i.unique && is(&i.columns));
    let found: Vec<u32> = primary.chain(unique.map(|i| i.id)).collect();
    if found.is_empty() {
        return Err(SqlError::new(
            SqlState::INVALID_COLUMN_REFERENCE,
            "there is no unique or exclusion constraint matching the ON CONFLICT specification",
        ));
    }
    Ok(Some(found))
}
