//! What a statement computes beside its rows, and the whole of its plan.

use std::sync::Arc;

use super::PhysicalPlan;
use crate::expr::Expr;
use crate::types::{Schema, SqlType};

/// One value computed once at execution start, before any row is read, in
/// order: an uncorrelated scalar subquery, or an expression over parameters
/// and constants that Postgres folds at plan time (so its error, such as
/// `22012` from `$1 / 0`, is raised even over an empty table). An expression
/// that is [stable](Expr::is_stable) is computed on its first read, because
/// Postgres computes it when a row does.
#[derive(Clone, Debug, PartialEq)]
pub enum InitValue {
    /// An expression over no columns; it may read earlier init values.
    Expr(Expr),
    /// A plan of one column: its single row's value, null for no row,
    /// `21000` for more than one.
    Subquery(Box<PhysicalPlan>),
    /// Rows that every [`PhysicalPlan::Common`] of it reads, computed once, as far as one of them
    /// has read (a `WITH` query).
    Rows(Box<PhysicalPlan>),
    /// What the step of the recursion after it reads: the rows the step before added.
    Work(Schema),
    /// The `RETURNING` rows of a write within a `WITH`, read like [`InitValue::Rows`]. Whoever runs
    /// the query runs the write, and gives its rows before they are read ([`Run::give_rows`]).
    ///
    /// [`Run::give_rows`]: crate::ops::Run::give_rows
    /// It has the query's name.
    Write(Box<PhysicalPlan>, Arc<str>),
    /// The rows of a recursion, read like [`InitValue::Rows`].
    Recursion(Box<Recursion>),
    /// A value of the row around the [`Subplan`] after it, which sets it.
    Outer(SqlType),
    /// A subquery that runs for each row that asks ([`Expr::Subplan`], [`PhysicalPlan::Lateral`]).
    Subplan(Box<Subplan>),
    /// A plan of one column: `x` in an [`Expr::Subplan`] of it is whether `x` is one of its values,
    /// as `IN` says.
    Set(Box<PhysicalPlan>),
}

/// A subquery that reads the row around it.
#[derive(Clone, Debug, PartialEq)]
pub struct Subplan {
    /// The first of the [`InitValue::Outer`] that are what it reads. The init values between them
    /// and this one are of the subquery: those that read them are computed anew for each run.
    pub first: usize,
    /// How many they are.
    pub outer: usize,
    /// Its rows.
    pub plan: PhysicalPlan,
    /// What they are to who asks.
    pub gives: Gives,
    /// For [`Gives::Exists`]: values that tell the same.
    pub known: Option<Known>,
}

/// Another way to an `EXISTS`: it holds if the last thing that the [`Subplan`] reads of a row, which
/// its plan does not use, is one of some values. They cost more than a run, and serve every row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Known {
    /// The [`InitValue::Set`] of them, an earlier one.
    pub set: usize,
    /// How many runs cost as much as they do.
    pub after: u32,
}

/// What a [`Subplan`] gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gives {
    /// The value of its one column in its one row: null for no row, `21000` for more than one.
    One,
    /// Whether it has a row.
    Exists,
    /// Whether its one column, a `bool`, is true in a row: null if it is in none and null in one.
    Any,
    /// Its rows, for a [`PhysicalPlan::Lateral`].
    Rows,
}

/// `WITH RECURSIVE`: the rows of `start`, then those that `step` makes of them, then those it
/// makes of these, until it makes none.
#[derive(Clone, Debug, PartialEq)]
pub struct Recursion {
    /// The first rows.
    pub start: PhysicalPlan,
    /// The next ones.
    pub step: PhysicalPlan,
    /// `UNION`: a row equal to an earlier one is dropped.
    pub distinct: bool,
    /// The [`InitValue::Work`] that `step` reads. The init values between it and this one are
    /// of the step too: those that read it are computed anew for each.
    pub work: usize,
}

impl InitValue {
    /// Whether it may give another value each time, or does something, by what it computes itself.
    pub fn is_volatile(&self) -> bool {
        fn draws(p: &PhysicalPlan) -> bool {
            p.exprs().into_iter().any(Expr::is_volatile) || p.children().into_iter().any(draws)
        }
        match self {
            InitValue::Expr(e) => e.is_volatile(),
            InitValue::Write(..) => true,
            v => v.plans().any(draws),
        }
    }

    /// Whether it does something that is not to be done before its value is asked for: it draws or locks.
    pub fn acts(&self) -> bool {
        fn locks(p: &PhysicalPlan) -> bool {
            matches!(p, PhysicalPlan::LockRows { .. }) || p.children().into_iter().any(locks)
        }
        self.is_volatile() || self.plans().any(locks)
    }

    /// Its plans.
    pub fn plans(&self) -> impl Iterator<Item = &PhysicalPlan> {
        let (one, two) = match self {
            InitValue::Expr(_) | InitValue::Work(_) | InitValue::Outer(_) => (None, None),
            InitValue::Subquery(p)
            | InitValue::Rows(p)
            | InitValue::Set(p)
            | InitValue::Write(p, _) => (Some(&**p), None),
            InitValue::Subplan(s) => (Some(&s.plan), None),
            InitValue::Recursion(r) => (Some(&r.start), Some(&r.step)),
        };
        one.into_iter().chain(two)
    }

    /// Its plans, to be changed.
    pub fn plans_mut(&mut self) -> impl Iterator<Item = &mut PhysicalPlan> {
        let (one, two) = match self {
            InitValue::Expr(_) | InitValue::Work(_) | InitValue::Outer(_) => (None, None),
            InitValue::Subquery(p)
            | InitValue::Rows(p)
            | InitValue::Set(p)
            | InitValue::Write(p, _) => (Some(&mut **p), None),
            InitValue::Subplan(s) => (Some(&mut s.plan), None),
            InitValue::Recursion(r) => (Some(&mut r.start), Some(&mut r.step)),
        };
        one.into_iter().chain(two)
    }
}

/// A statement's plan: init values, then the tree that reads them through
/// [`Expr::InitRef`].
#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    /// Values computed first, in order.
    pub init: Vec<InitValue>,
    /// The plan.
    pub root: PhysicalPlan,
}
