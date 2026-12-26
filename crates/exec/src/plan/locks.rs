//! `FOR UPDATE`, `FOR NO KEY UPDATE`, `FOR SHARE` and `FOR KEY SHARE`.

use super::{PhysicalPlan, TableRef};

/// How strong a lock of a row is (`LockClauseStrength`), the weakest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Strength {
    /// `FOR KEY SHARE`.
    KeyShare,
    /// `FOR SHARE`.
    Share,
    /// `FOR NO KEY UPDATE`.
    NoKeyUpdate,
    /// `FOR UPDATE`.
    Update,
}

/// What to do about a row that another transaction has locked (`LockWaitPolicy`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IfHeld {
    /// Wait for it.
    Wait,
    /// `SKIP LOCKED`: leave the row out.
    Skip,
    /// `NOWAIT`: fail with `55P03`.
    Fail,
}

/// A lock that a [`PhysicalPlan::LockRows`] takes for each of its rows.
#[derive(Clone, Debug, PartialEq)]
pub struct RowLock {
    /// The table.
    pub table: TableRef,
    /// The columns of the input that are the table's primary key; those of the partition key that it lacks
    /// follow, if the table is divided.
    pub key: Vec<usize>,
    /// How strong it is.
    pub strength: Strength,
    /// What to do if it cannot be had now.
    pub held: IfHeld,
    /// Which of [`LookAgain::leaves`] the table's row is.
    pub leaf: usize,
}

/// Postgres's `EvalPlanQual` for a locked row: the query's tables, conditions and select list again,
/// each table being the one row that the row at hand has of it.
#[derive(Clone, Debug, PartialEq)]
pub struct LookAgain {
    /// The tables, functions and subqueries that a row is joined from.
    pub leaves: Vec<Leaf>,
    /// The input over those: its rows have the input's columns.
    pub plan: PhysicalPlan,
}

/// One table that a row is joined from.
#[derive(Clone, Debug, PartialEq)]
pub struct Leaf {
    /// The [`InitValue::Work`](super::InitValue::Work) that stands for its one row, or for none where
    /// an outer join found none.
    pub work: usize,
    /// Its columns, those of the init value, by their ordinals in the input.
    pub columns: Vec<usize>,
    /// The same by their ordinals in the table, if it is one that is locked.
    pub stored: Vec<usize>,
    /// A column of the input that is null where the outer join found none.
    pub found: Option<usize>,
}

impl PhysicalPlan {
    /// Adds the tables whose rows it locks, by id, and how.
    pub(crate) fn locks(&self, out: &mut Vec<(u64, Strength)>) {
        if let PhysicalPlan::LockRows { locks, .. } = self {
            out.extend(locks.iter().map(|l| (l.table.id, l.strength)));
        }
        self.children().into_iter().for_each(|p| p.locks(out));
    }
}
