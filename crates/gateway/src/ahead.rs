//! A row read before its statement runs. The executor does not wait, and a row of another node takes
//! a round trip: read ahead it costs no thread, and it can be asked for along with its table's lock.

use pscale_catalog::key;
use pscale_exec::ops::sole_row;
use pscale_exec::plan::PhysicalPlan;
use pscale_exec::types::Datum;
use pscale_sql::plan::Program;

/// The row, if there is one, and its key.
pub(crate) struct Ahead {
    pub(crate) key: Vec<u8>,
    pub(crate) row: Option<Vec<u8>>,
}

/// What reads the rows that `program` begins with.
pub(crate) fn root(program: &Program) -> &PhysicalPlan {
    match program {
        Program::Read(q) => &q.root,
        Program::Write(w) => &w.source.root,
    }
}

/// The table and the key of the one row that `plan` reads by a primary key known now, in database
/// `db`; none if it reads anything else, or fails to: that is for the statement to say.
pub(crate) fn key_of(
    db: u64,
    plan: &PhysicalPlan,
    param: impl Fn(usize) -> Option<Datum>,
) -> Option<(u64, Vec<u8>)> {
    let (table, values) = sole_row(plan, param)?;
    let mut k = Vec::with_capacity(key::PREFIX);
    key::begin(&mut k, db, u32::try_from(table.id).ok()?, 0);
    let found = key::find(&mut k, &values).ok()?;
    found.then_some((table.id, k))
}
