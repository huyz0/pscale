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
