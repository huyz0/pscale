//! What a write has beside the rows of its table.

use super::PhysicalPlan;
use crate::types::Field;

/// What an `UPDATE ... FROM` or a `DELETE ... USING` has beside its table's rows.
#[derive(Clone, Debug, PartialEq)]
pub struct Joined {
    /// The columns of the other tables that are read once a row is found: by the condition, the
    /// new values or `RETURNING`.
    pub columns: Vec<Field>,
    /// The source again over a row of the table that changed since, and the values of `columns`
    /// that it was joined to: Postgres's `EvalPlanQual`. The runner names the two tables it reads.
    /// None in an [`OnConflict`], whose rows are locked before the source reads them.
    pub recheck: Option<PhysicalPlan>,
}

/// What is done with a row of a `MERGE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// The values of its columns become a new row.
    Insert,
    /// They become those of the row that it is.
    Update,
    /// The row that it is goes.
    Delete,
}

impl Action {
    /// Its name, as `MERGE_ACTION()` gives it.
    pub fn name(self) -> &'static str {
        match self {
            Action::Insert => "INSERT",
            Action::Update => "UPDATE",
            Action::Delete => "DELETE",
        }
    }
}

/// What makes a [`PhysicalPlan::Update`] a `MERGE`. The last of its [`Joined::columns`] is an `int4`: the
/// place in `actions` of what is done with the row, null for nothing. A row that is inserted has nulls
/// where the others have the table's columns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merge {
    /// What its `WHEN`s do.
    pub actions: Vec<Action>,
    /// The columns that those set which update.
    pub updates: Vec<usize>,
    /// Which of [`Joined::columns`] is null where the row was joined to none, if there may be such.
    pub from: Option<usize>,
}

/// What an `INSERT` does with a row that another is in the way of.
#[derive(Clone, Debug, PartialEq)]
pub struct OnConflict {
    /// The unique indexes that count, 0 for the primary key; `None` for all.
    pub arbiters: Option<Vec<u32>>,
    /// `DO UPDATE`: a [`PhysicalPlan::Update`] of the rows in the way. Its [`Joined::columns`] are
    /// first an `int4`, which of the statement's rows met that one, and then what is read of the
    /// row that was to be inserted.
    pub update: Option<PhysicalPlan>,
}

/// The columns of `joined`, if there is one.
pub(super) fn columns(joined: &Option<Box<Joined>>) -> &[Field] {
    joined.as_ref().map_or(&[], |j| &j.columns)
}
