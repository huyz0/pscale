//! A row read before its statement runs. The executor does not wait, and a row of another node takes
//! a round trip: read ahead it costs no thread, and it can be asked for along with its table's lock.

use std::pin::pin;

use pscale_catalog::key;
use pscale_exec::ops::sole_row;
use pscale_exec::plan::{PhysicalPlan, Pin};
use pscale_exec::types::Datum;
use pscale_sql::plan::Program;
use pscale_sql::plan::program::{Write, WriteKind};
use pscale_txn::LockMode;

use crate::error::{Failure, Result};
use crate::foresee;
use crate::see::Seen;
use crate::session::Session;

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
        Program::With(w) => root(&w.main),
    }
}

/// How `w` locks the row under the key it begins with, if it is to write it whatever the row says.
/// An update may need more, if it changes a key, and says so then.
pub(crate) fn lock_of(w: &Write) -> Option<LockMode> {
    let mut plan = &w.source.root;
    while let PhysicalPlan::Project { input, .. } = plan {
        plan = input;
    }
    match (plan, &w.kind) {
        (PhysicalPlan::PkGet { filter: None, .. }, WriteKind::Update(_)) => {
            Some(LockMode::NoKeyUpdate)
        }
        (PhysicalPlan::PkGet { filter: None, .. }, WriteKind::Delete) => Some(LockMode::Update),
        _ => None,
    }
}

/// The table and the key of the one row that `plan` reads by a primary key known now, in database
/// `db`; none if it reads anything else, or fails to: that is for the statement to say. `here`
/// knows the table and where its rows are stored. Of a divided table `part` knows the partition with some
/// values of its columns, and where that is stored.
pub(crate) fn key_of(
    db: u64,
    plan: &PhysicalPlan,
    param: impl Fn(usize) -> Option<Datum>,
    here: impl FnOnce(u64) -> Option<(u32, u32)>,
    part: impl FnOnce(u64, &[Pin]) -> Option<(u32, u32)>,
) -> Option<(u64, Vec<u8>)> {
    let (table, values) = sole_row(plan, param)?;
    let (id, heap) = match table.is_divided() {
        true => {
            let pins = table
                .primary_key
                .iter()
                .copied()
                .zip(values.iter().cloned());
            part(table.id, &pins.collect::<Vec<_>>())?
        }
        false => here(table.id)?,
    };
    let mut k = Vec::with_capacity(key::PREFIX);
    key::begin(&mut k, db, id, heap);
    let found = key::find(&mut k, &values).ok()?;
    found.then_some((table.id, k))
}

impl Session {
    /// The one row that `program` begins with, if it lies in another group than the transaction.
    pub(crate) async fn read_ahead(
        &self,
        seen: &Seen,
        program: &Program,
        params: &[Datum],
    ) -> Result<Option<Ahead>> {
        let param = |n: usize| params.get(n.checked_sub(1)?).cloned();
        let part = |id, pins: &_| foresee::stored(foresee::part(&seen.catalog, id, pins)?);
        let here = |id| foresee::stored(foresee::table(&seen.catalog, id)?);
        let Some((_, key)) = key_of(self.db.data.id(), root(program), param, here, part) else {
            return Ok(None);
        };
        let table = key::table_of(&key).and_then(|id| seen.catalog.by_id(id));
        let group = table.map(|t| t.group);
        let Some(group) = group.filter(|g| *g != self.db.data.home()) else {
            return Ok(None);
        };
        let read = Box::pin(async {
            let at = seen.txn.at(group).await?;
            let row = at.read(seen.view, &key, |v| v.map(<[u8]>::to_vec)).await;
            row.map_err(Failure::from)
        });
        let row = self.stop.unless(pin!(read)).await?;
        Ok(Some(Ahead { key, row }))
    }
}

#[cfg(test)]
mod tests {
    use pscale_exec::scalar::eval::Env;
    use pscale_sql::MemCatalog;
    use pscale_sql::cache::Prepared;

    use super::*;

    /// A row is locked before its statement runs only if the statement writes it whatever it holds:
    /// Postgres locks no row that a condition leaves out.
    #[test]
    fn a_row_is_locked_ahead_if_nothing_but_its_key_decides() {
        let mut c = MemCatalog::new();
        c.apply_ddl("create table t (a int4 primary key, b int4)")
            .unwrap();
        let lock = |sql: &str| {
            let (all, planned) = (Default::default(), Default::default());
            let p = Prepared::new(&c, &all, &planned, sql, &[], &Env::default()).unwrap();
            let program = p.program().unwrap().0;
            let param = |_| Some(Datum::Int4(1));
            let key = key_of(
                1,
                root(program),
                param,
                |id| Some((id as u32, 0)),
                |_, _| None,
            );
            assert_eq!(key.map(|(table, _)| table), Some(16_384), "{sql}");
            match program {
                Program::Write(w) => lock_of(w),
                _ => panic!("{sql} writes"),
            }
        };
        let update = Some(LockMode::NoKeyUpdate);
        assert_eq!(lock("update t set b = b + $1 where a = $2"), update);
        assert_eq!(lock("update t set b = 1 where a = $1 returning b"), update);
        assert_eq!(lock("delete from t where a = $1"), Some(LockMode::Update));
        assert_eq!(lock("update t set b = 1 where a = $1 and b > 0"), None);
        assert_eq!(lock("delete from t where a = $1 and b > $2"), None);
    }
}
