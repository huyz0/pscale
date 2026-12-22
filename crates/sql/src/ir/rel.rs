//! The logical plan: relations over the bound expressions.

use std::sync::Arc;

use super::{AggCall, ColId, Expr, JoinKind, SortKey};
use crate::catalog::TableDef;
use crate::types::SqlType;

/// A relation in the logical plan; each produces columns with ids.
#[derive(Clone, Debug, PartialEq)]
pub enum Rel {
    /// A table, all its columns.
    Scan {
        /// The table.
        table: Arc<TableDef>,
        /// One id per column, in the table's order.
        cols: Vec<ColId>,
    },
    /// Literal rows.
    Values {
        /// The rows.
        rows: Vec<Vec<Expr>>,
        /// The columns produced.
        cols: Vec<(ColId, SqlType)>,
    },
    /// Rows where the predicate is true.
    Filter {
        /// The input.
        input: Box<Rel>,
        /// The predicate.
        pred: Expr,
    },
    /// Computed columns; the output is exactly these.
    Project {
        /// The input.
        input: Box<Rel>,
        /// `(id, value)` per output column.
        exprs: Vec<(ColId, Expr)>,
    },
    /// A join; the output is the left's columns then the right's (the left's alone for semi
    /// and anti).
    Join {
        /// The kind.
        kind: JoinKind,
        /// The left input.
        left: Box<Rel>,
        /// The right input.
        right: Box<Rel>,
        /// The condition, `None` for a cross join.
        on: Option<Expr>,
    },
    /// Groups and aggregates; the output is the group columns then the aggregates.
    Aggregate {
        /// The input.
        input: Box<Rel>,
        /// `(id, key)` per group key.
        groups: Vec<(ColId, Expr)>,
        /// `(id, call)` per aggregate.
        aggs: Vec<(ColId, AggCall)>,
    },
    /// Rows in key order.
    Sort {
        /// The input.
        input: Box<Rel>,
        /// The keys.
        keys: Vec<SortKey>,
    },
    /// `OFFSET` then `LIMIT`.
    Limit {
        /// The input.
        input: Box<Rel>,
        /// `LIMIT`, an `int8` value with no columns.
        limit: Option<Expr>,
        /// `OFFSET`, likewise.
        offset: Option<Expr>,
    },
}

impl Rel {
    /// The output columns with their types.
    pub fn output(&self) -> Vec<(ColId, SqlType)> {
        match self {
            Rel::Scan { table, cols } => cols
                .iter()
                .zip(&table.columns)
                .map(|(id, c)| (*id, c.ty))
                .collect(),
            Rel::Values { cols, .. } => cols.clone(),
            Rel::Filter { input, .. } | Rel::Sort { input, .. } | Rel::Limit { input, .. } => {
                input.output()
            }
            Rel::Project { exprs, .. } => exprs.iter().map(|(id, e)| (*id, e.ty())).collect(),
            Rel::Join {
                kind, left, right, ..
            } => {
                let mut o = left.output();
                if !matches!(kind, JoinKind::Semi | JoinKind::Anti) {
                    o.extend(right.output());
                }
                o
            }
            Rel::Aggregate { groups, aggs, .. } => groups
                .iter()
                .map(|(id, e)| (*id, e.ty()))
                .chain(aggs.iter().map(|(id, a)| (*id, a.ty)))
                .collect(),
        }
    }

    /// The direct inputs.
    pub fn inputs(&self) -> impl Iterator<Item = &Rel> {
        let pair: [Option<&Rel>; 2] = match self {
            Rel::Scan { .. } | Rel::Values { .. } => [None, None],
            Rel::Filter { input, .. }
            | Rel::Project { input, .. }
            | Rel::Aggregate { input, .. }
            | Rel::Sort { input, .. }
            | Rel::Limit { input, .. } => [Some(input), None],
            Rel::Join { left, right, .. } => [Some(left), Some(right)],
        };
        pair.into_iter().flatten()
    }

    /// Whether any expression in it calls a function that may give another value on every call.
    pub fn draws(&self) -> bool {
        let mut draws = false;
        self.each_expr(|e| draws = draws || e.draws());
        draws || self.inputs().any(Rel::draws)
    }

    /// Calls `f` on every expression this node holds (not its inputs').
    pub fn each_expr<'a>(&'a self, mut f: impl FnMut(&'a Expr)) {
        match self {
            Rel::Scan { .. } => {}
            Rel::Values { rows, .. } => rows.iter().flatten().for_each(f),
            Rel::Filter { pred, .. } => f(pred),
            Rel::Project { exprs, .. } => exprs.iter().for_each(|(_, e)| f(e)),
            Rel::Join { on, .. } => on.iter().for_each(f),
            Rel::Aggregate { groups, aggs, .. } => {
                groups.iter().for_each(|(_, e)| f(e));
                aggs.iter()
                    .flat_map(|(_, a)| a.arg.iter().chain(&a.second).chain(&a.filter))
                    .for_each(f);
            }
            Rel::Sort { keys, .. } => keys.iter().for_each(|k| f(&k.expr)),
            Rel::Limit { limit, offset, .. } => limit.iter().chain(offset).for_each(f),
        }
    }

    /// The direct inputs, mutably.
    pub fn inputs_mut(&mut self) -> impl Iterator<Item = &mut Rel> {
        let pair: [Option<&mut Rel>; 2] = match self {
            Rel::Scan { .. } | Rel::Values { .. } => [None, None],
            Rel::Filter { input, .. }
            | Rel::Project { input, .. }
            | Rel::Aggregate { input, .. }
            | Rel::Sort { input, .. }
            | Rel::Limit { input, .. } => [Some(input), None],
            Rel::Join { left, right, .. } => [Some(left), Some(right)],
        };
        pair.into_iter().flatten()
    }

    /// Calls `f` on every expression this node holds, mutably.
    pub fn each_expr_mut(&mut self, mut f: impl FnMut(&mut Expr)) {
        match self {
            Rel::Scan { .. } => {}
            Rel::Values { rows, .. } => rows.iter_mut().flatten().for_each(f),
            Rel::Filter { pred, .. } => f(pred),
            Rel::Project { exprs, .. } => exprs.iter_mut().for_each(|(_, e)| f(e)),
            Rel::Join { on, .. } => on.iter_mut().for_each(f),
            Rel::Aggregate { groups, aggs, .. } => {
                groups.iter_mut().for_each(|(_, e)| f(e));
                aggs.iter_mut()
                    .flat_map(|(_, a)| a.arg.iter_mut().chain(&mut a.second).chain(&mut a.filter))
                    .for_each(f);
            }
            Rel::Sort { keys, .. } => keys.iter_mut().for_each(|k| f(&mut k.expr)),
            Rel::Limit { limit, offset, .. } => {
                limit.iter_mut().chain(offset.iter_mut()).for_each(f)
            }
        }
    }

    /// Column ids read inside this relation that no relation inside it produces: its outer
    /// references.
    pub fn free_columns(&self, out: &mut Vec<ColId>) {
        let mut produced = Vec::new();
        let mut read = Vec::new();
        self.walk(&mut |r| {
            produced.extend(r.output().into_iter().map(|(id, _)| id));
            if let Rel::Aggregate { aggs, .. } = r {
                produced.extend(aggs.iter().map(|(id, _)| *id));
            }
            r.each_expr(|e| e.columns(&mut read));
        });
        out.extend(read.into_iter().filter(|c| !produced.contains(c)));
    }

    /// Calls `f` on this relation and every one inside it.
    pub fn walk(&self, f: &mut impl FnMut(&Rel)) {
        f(self);
        for i in self.inputs() {
            i.walk(f);
        }
    }
}
