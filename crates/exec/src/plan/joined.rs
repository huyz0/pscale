//! A write whose rows are joined to other tables.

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
    pub recheck: PhysicalPlan,
}

/// The columns of `joined`, if there is one.
pub(super) fn columns(joined: &Option<Box<Joined>>) -> &[Field] {
    joined.as_ref().map_or(&[], |j| &j.columns)
}
