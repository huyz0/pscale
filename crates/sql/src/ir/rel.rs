//! The logical plan: relations over the bound expressions.

use pscale_exec::plan::{IfHeld, Strength};
use pscale_exec::sets::SetFunc;
use std::sync::Arc;

use super::{AggCall, ColId, Expr, WindowCall, WindowFrame};
use crate::bind::Statement;
use crate::catalog::TableDef;
use crate::types::SqlType;

/// A join's kind, as written; `RIGHT` is kept for describe and swapped by the planner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinKind {
    /// `INNER` or `CROSS`.
    Inner,
    /// `LEFT`.
    Left,
    /// `RIGHT`.
    Right,
    /// `FULL`.
    Full,
    /// Rows of the left side with a match (from `EXISTS` and `IN`).
    Semi,
    /// Rows of the left side without a match (from `NOT EXISTS`).
    Anti,
}

/// A call of a function that gives rows.
#[derive(Clone, Debug, PartialEq)]
pub struct SetCall {
    /// The function.
    pub func: SetFunc,
    /// Its arguments, coerced.
    pub args: Vec<Expr>,
    /// Its columns.
    pub cols: Vec<(ColId, SqlType)>,
}

/// A reference to a query of a `WITH`.
#[derive(Clone, Debug, PartialEq)]
pub struct Common {
    /// The query's number; the planner makes it that of its init value.
    pub id: u32,
    /// The columns produced.
    pub cols: Vec<(ColId, SqlType)>,
    /// The column of the query that each of them is.
    pub from: Vec<ColId>,
    /// How many rows it is taken to have, once the planner knows.
    pub rows: f64,
}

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
    /// Every row of the input beside each row of the sets that calls give for it, all in step;
    /// the output is the input's columns, each call's, and the row's number.
    Expand {
        /// The input.
        input: Box<Rel>,
        /// The calls.
        sets: Vec<SetCall>,
        /// `WITH ORDINALITY`: the column that numbers an input row's rows from 1.
        ordinality: Option<ColId>,
        /// `LEFT JOIN LATERAL`: an input row with no other is kept with nulls.
        outer: bool,
        /// With `outer`, the join's condition.
        on: Option<Expr>,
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
    /// The rows of each input after those of the one before; the output is `cols`, and an input's
    /// n-th column is the n-th of them, of the same type.
    Append {
        /// The inputs.
        inputs: Vec<Rel>,
        /// Whether a grouping above takes from the rows of one input those of another, which may
        /// be equal and yet not alike (`1.0` and `1.00`): all are then needed, whatever is asked
        /// of the result.
        whole: bool,
        /// The columns produced.
        cols: Vec<(ColId, SqlType)>,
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
    /// Window functions over an input sorted by the partitions' keys and then in their order; the
    /// output is the input's columns then the calls'.
    Window {
        /// The input.
        input: Box<Rel>,
        /// The columns that partitions differ in.
        partition: Vec<Expr>,
        /// The order in a partition, by columns.
        order: Vec<SortKey>,
        /// The rows that a row's calls read.
        frame: Box<WindowFrame>,
        /// `(id, call)` per call.
        calls: Vec<(ColId, WindowCall)>,
    },
    /// Rows in key order.
    Sort {
        /// The input.
        input: Box<Rel>,
        /// The keys.
        keys: Vec<SortKey>,
    },
    /// `WITH`: the output is the input's. Only until the planner takes the queries out.
    With {
        /// Each query's number, and, of a recursive one, that of its step's input and whether
        /// equal rows are one.
        queries: Vec<(u32, Option<(u32, bool)>)>,
        /// The queries: of a recursive one the start, then the step.
        defs: Vec<Rel>,
        /// What reads them.
        input: Box<Rel>,
    },
    /// The rows of a query of a `WITH`.
    Common(Common),
    /// Each row of the input beside each that a subquery which reads it gives. Only the planner makes
    /// these, of a [`Rel::Join`] whose right side reads the left.
    Lateral {
        /// The left side.
        input: Box<Rel>,
        /// The subquery's init value.
        index: usize,
        /// What it reads of the row.
        args: Vec<Expr>,
        /// `LEFT JOIN`: a row for which it gives none stands beside nulls.
        outer: bool,
        /// The subquery's columns.
        cols: Vec<(ColId, SqlType)>,
        /// The column of the subquery that each of them is.
        from: Vec<ColId>,
        /// How many rows it is taken to give, once the planner knows.
        rows: f64,
    },
    /// `DISTINCT ON`: the first row of each stretch of equal `on`, over a sort by them.
    First {
        /// The input.
        input: Box<Rel>,
        /// Columns of the input.
        on: Vec<Expr>,
    },
    /// A write that is a query of a `WITH`, and what the query is called. Its rows are those of its `RETURNING`. Only until the
    /// planner takes the queries out.
    Write(Box<Statement>, Arc<str>),
    /// `OFFSET` then `LIMIT`.
    Limit {
        /// The input.
        input: Box<Rel>,
        /// `LIMIT`, an `int8` value with no columns.
        limit: Option<Expr>,
        /// `OFFSET`, likewise.
        offset: Option<Expr>,
    },
    /// `FOR UPDATE` and the like: the rows of the input whose rows of tables are locked, as they are
    /// then.
    LockRows {
        /// The input.
        input: Box<Rel>,
        /// The tables whose rows are locked.
        marks: Vec<Mark>,
        /// What a row of the input is joined from, once the planner knows.
        leaves: Vec<Leaf>,
        /// The input over the one row that each of `leaves` has then.
        again: Option<Box<Rel>>,
    },
}

/// A table whose rows a query locks (`RowMarkClause`).
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    /// The table.
    pub table: Arc<TableDef>,
    /// The ids of its scan's columns.
    pub cols: Vec<ColId>,
    /// How strong the locks are.
    pub strength: Strength,
    /// What to do about a row that another transaction has locked.
    pub held: IfHeld,
}

impl Mark {
    /// Its columns that are the table's primary key, or the hidden row id.
    pub fn key(&self) -> Vec<ColId> {
        match &self.table.primary_key {
            Some(key) => key.iter().map(|&k| self.cols[k]).collect(),
            // A catalog that tells of no row id has it last.
            None => {
                let mut all = self.cols.iter().zip(&self.table.columns);
                let id = all.find(|(_, c)| c.is_row_id()).map(|(id, _)| id);
                id.or(self.cols.last()).copied().into_iter().collect()
            }
        }
    }
}

/// One of the tables, functions and subqueries that a row to lock is joined from.
#[derive(Clone, Debug, PartialEq)]
pub struct Leaf {
    /// The init that stands for its row.
    pub work: u32,
    /// The columns that are read of it.
    pub cols: Vec<ColId>,
    /// One of `cols`, never null, if an outer join may find no row of it.
    pub found: Option<ColId>,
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
            Rel::Values { cols, .. } | Rel::Append { cols, .. } => cols.clone(),
            Rel::Common(c) => c.cols.clone(),
            Rel::Write(w, _) => w.returned(),
            Rel::Filter { input, .. }
            | Rel::Sort { input, .. }
            | Rel::First { input, .. }
            | Rel::Limit { input, .. }
            | Rel::LockRows { input, .. }
            | Rel::With { input, .. } => input.output(),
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
            Rel::Lateral { input, cols, .. } => {
                let mut o = input.output();
                o.extend(cols);
                o
            }
            Rel::Expand {
                input,
                sets,
                ordinality,
                ..
            } => {
                let mut o = input.output();
                o.extend(sets.iter().flat_map(|s| s.cols.iter().copied()));
                o.extend(ordinality.map(|id| (id, SqlType::new(crate::types::INT8))));
                o
            }
            Rel::Window { input, calls, .. } => {
                let mut o = input.output();
                o.extend(calls.iter().map(|(id, c)| (*id, c.ty)));
                o
            }
            Rel::Aggregate { groups, aggs, .. } => groups
                .iter()
                .map(|(id, e)| (*id, e.ty()))
                .chain(aggs.iter().map(|(id, a)| (*id, a.ty)))
                .collect(),
        }
    }

    /// The direct inputs, the queries of a `WITH` first.
    pub fn inputs(&self) -> impl Iterator<Item = &Rel> {
        let pair: [Option<&Rel>; 2] = match self {
            Rel::Scan { .. } | Rel::Values { .. } | Rel::Append { .. } | Rel::Common(_) => {
                [None, None]
            }
            Rel::Filter { input, .. }
            | Rel::Project { input, .. }
            | Rel::Expand { input, .. }
            | Rel::Lateral { input, .. }
            | Rel::Aggregate { input, .. }
            | Rel::Window { input, .. }
            | Rel::Sort { input, .. }
            | Rel::First { input, .. }
            | Rel::Limit { input, .. }
            | Rel::With { input, .. } => [Some(input), None],
            Rel::Join { left, right, .. } => [Some(left), Some(right)],
            Rel::LockRows { input, again, .. } => [Some(input), again.as_deref()],
            Rel::Write(w, _) => w.sources(),
        };
        let many = match self {
            Rel::Append { inputs, .. } | Rel::With { defs: inputs, .. } => &inputs[..],
            _ => &[],
        };
        many.iter().chain(pair.into_iter().flatten())
    }

    /// Whether any expression in it calls a function that may give another value on every call, or it
    /// locks rows: it is then run once, where it is.
    pub fn draws(&self) -> bool {
        let mut draws = matches!(self, Rel::LockRows { .. });
        self.each_expr(|e| draws = draws || e.draws());
        draws || self.inputs().any(Rel::draws)
    }

    /// Calls `f` on every expression this node holds (not its inputs').
    pub fn each_expr<'a>(&'a self, mut f: impl FnMut(&'a Expr)) {
        match self {
            Rel::Scan { .. }
            | Rel::Append { .. }
            | Rel::With { .. }
            | Rel::LockRows { .. }
            | Rel::Common(_) => {}
            Rel::Write(w, _) => w.each_expr(&mut f),
            Rel::Values { rows, .. } => rows.iter().flatten().for_each(f),
            Rel::Filter { pred, .. } => f(pred),
            Rel::Project { exprs, .. } => exprs.iter().for_each(|(_, e)| f(e)),
            Rel::Expand { sets, on, .. } => {
                sets.iter().flat_map(|s| &s.args).chain(on).for_each(f);
            }
            Rel::Lateral { args, .. } => args.iter().for_each(f),
            Rel::Join { on, .. } => on.iter().for_each(f),
            Rel::Aggregate { groups, aggs, .. } => {
                groups.iter().for_each(|(_, e)| f(e));
                let all = aggs.iter().map(|(_, a)| a);
                all.flat_map(|a| a.exprs().chain(&a.direct)).for_each(f);
            }
            Rel::Window {
                partition,
                order,
                frame,
                calls,
                ..
            } => {
                let keys = order.iter().map(|k| &k.expr);
                let keys = partition.iter().chain(keys);
                let calls = calls.iter().flat_map(|(_, c)| c.exprs());
                keys.chain(frame.exprs()).chain(calls).for_each(f);
            }
            Rel::Sort { keys, .. } => keys.iter().for_each(|k| f(&k.expr)),
            Rel::First { on, .. } => on.iter().for_each(f),
            Rel::Limit { limit, offset, .. } => limit.iter().chain(offset).for_each(f),
        }
    }

    /// The direct inputs, mutably.
    pub fn inputs_mut(&mut self) -> impl Iterator<Item = &mut Rel> {
        let (pair, many): ([Option<&mut Rel>; 2], &mut [Rel]) = match self {
            Rel::Scan { .. } | Rel::Values { .. } | Rel::Common(_) => ([None, None], &mut []),
            Rel::With { defs, input, .. } => ([Some(input), None], &mut defs[..]),
            Rel::Append { inputs, .. } => ([None, None], &mut inputs[..]),
            Rel::Filter { input, .. }
            | Rel::Project { input, .. }
            | Rel::Expand { input, .. }
            | Rel::Lateral { input, .. }
            | Rel::Aggregate { input, .. }
            | Rel::Window { input, .. }
            | Rel::Sort { input, .. }
            | Rel::First { input, .. }
            | Rel::Limit { input, .. } => ([Some(input), None], &mut []),
            Rel::Join { left, right, .. } => ([Some(left), Some(right)], &mut []),
            Rel::LockRows { input, again, .. } => ([Some(input), again.as_deref_mut()], &mut []),
            Rel::Write(w, _) => (w.sources_mut(), &mut []),
        };
        many.iter_mut().chain(pair.into_iter().flatten())
    }

    /// Calls `f` on every expression this node holds, mutably.
    pub fn each_expr_mut(&mut self, mut f: impl FnMut(&mut Expr)) {
        match self {
            Rel::Scan { .. }
            | Rel::Append { .. }
            | Rel::With { .. }
            | Rel::LockRows { .. }
            | Rel::Common(_) => {}
            Rel::Write(w, _) => w.each_expr_mut(&mut f),
            Rel::Values { rows, .. } => rows.iter_mut().flatten().for_each(f),
            Rel::Filter { pred, .. } => f(pred),
            Rel::Project { exprs, .. } => exprs.iter_mut().for_each(|(_, e)| f(e)),
            Rel::Expand { sets, on, .. } => {
                let args = sets.iter_mut().flat_map(|s| &mut s.args);
                args.chain(on).for_each(f);
            }
            Rel::Lateral { args, .. } => args.iter_mut().for_each(f),
            Rel::Join { on, .. } => on.iter_mut().for_each(f),
            Rel::Aggregate { groups, aggs, .. } => {
                groups.iter_mut().for_each(|(_, e)| f(e));
                for (_, a) in aggs {
                    a.exprs_mut().for_each(&mut f);
                    a.direct.iter_mut().for_each(&mut f);
                }
            }
            Rel::Window {
                partition,
                order,
                frame,
                calls,
                ..
            } => {
                let keys = order.iter_mut().map(|k| &mut k.expr);
                let keys = partition.iter_mut().chain(keys);
                let calls = calls.iter_mut().flat_map(|(_, c)| c.exprs_mut());
                keys.chain(frame.exprs_mut()).chain(calls).for_each(f);
            }
            Rel::Sort { keys, .. } => keys.iter_mut().for_each(|k| f(&mut k.expr)),
            Rel::First { on, .. } => on.iter_mut().for_each(f),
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

    /// Whether it reads a query of a `WITH` that `which` names, its subqueries included.
    pub fn reads_common(&self, which: &dyn Fn(u32) -> bool) -> bool {
        let mut reads = matches!(self, Rel::Common(c) if which(c.id));
        self.each_expr(|e| {
            e.visit(&mut |e| {
                if let Expr::Subquery { rel, .. } = e {
                    reads = reads || rel.reads_common(which);
                }
            });
        });
        reads || self.inputs().any(|i| i.reads_common(which))
    }

    /// Calls `f` on this relation and every one inside it.
    pub fn walk(&self, f: &mut impl FnMut(&Rel)) {
        f(self);
        for i in self.inputs() {
            i.walk(f);
        }
    }
}

/// One `ORDER BY` key.
#[derive(Clone, Debug, PartialEq)]
pub struct SortKey {
    /// The value.
    pub expr: Expr,
    /// `DESC`.
    pub descending: bool,
    /// `NULLS FIRST`.
    pub nulls_first: bool,
}
