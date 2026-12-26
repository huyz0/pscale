//! `ALTER TABLE` and the foreign keys that a table has, or that refer to it.

use std::sync::Arc;

use pscale_sql::SqlState;
use pscale_sql::foreign::ForeignKey;
use pscale_sql::utility::Retyped;
use pscale_store::Txn;

use super::{Change, no_constraint};
use crate::define::error;
use crate::foreign::comparable;
use crate::snapshot::Snapshot;
use crate::stored::corrupt;
use crate::table::Table;
use crate::{Database, Error};

impl Change<'_> {
    /// `VALIDATE CONSTRAINT` of a foreign key.
    pub(super) fn validate_foreign(&mut self, k: &ForeignKey) -> Result<(), Error> {
        if k.valid {
            return Ok(());
        }
        self.out.foreign.push((k.table, k.id));
        let valid = ForeignKey {
            valid: true,
            ..k.clone()
        };
        self.db.put_foreign(self.txn, &valid, Some(k))
    }

    /// `ATExecAlterConstraint`.
    pub(super) fn alter_foreign(
        &self,
        table: &Table,
        name: &str,
        (deferrable, deferred): (bool, bool),
    ) -> Result<(), Error> {
        let Some(k) = table.foreign.iter().find(|k| k.name == name) else {
            let is = table.has_constraint(name);
            return Err(match is {
                true => {
                    let table = &table.def.name;
                    let e = format!(
                        "constraint \"{name}\" of relation \"{table}\" is not a foreign key constraint"
                    );
                    error(SqlState::WRONG_OBJECT_TYPE, e)
                }
                false => error(SqlState::UNDEFINED_OBJECT, no_constraint(name, &table.def)),
            });
        };
        let new = ForeignKey {
            deferrable,
            deferred,
            ..(**k).clone()
        };
        self.db.put_foreign(self.txn, &new, Some(k))
    }

    /// The foreign keys that `of` picks, with the tables that have them and those that they refer to.
    pub(super) async fn foreign_keys(
        &self,
        of: impl Fn(&ForeignKey) -> bool,
    ) -> Result<Vec<(Arc<ForeignKey>, Arc<Table>, Arc<Table>)>, Error> {
        let known = Box::pin(Snapshot::newest(self.txn, self.db)).await?;
        let mut out = Vec::new();
        for k in known.foreign().filter(|k| of(k)) {
            let table = |id| known.by_id(id).cloned().ok_or_else(corrupt);
            out.push((Arc::clone(k), table(k.table)?, table(k.of)?));
        }
        out.sort_by_key(|(k, ..)| k.id);
        Ok(out)
    }

    /// Has the foreign keys over one of the `changed` columns, on either side, tested again
    /// (`ATPostAlterTypeCleanup`). They keep their ids: who took away a row that they may be about is to find
    /// them once this has committed.
    pub(super) async fn foreign_again(&mut self, changed: &[Retyped]) -> Result<(), Error> {
        let id = self.id;
        let is = |c: &usize| changed.iter().any(|r| r.column == *c);
        let concerns = |k: &ForeignKey| {
            k.table == id && k.columns.iter().any(is) || k.of == id && k.keys.iter().any(is)
        };
        if self.foreign_keys(concerns).await?.is_empty() {
            return Ok(());
        }
        self.db.lock_referring(self.txn, id).await?;
        for (k, table, of) in self.foreign_keys(concerns).await? {
            comparable(&k, &table.def, &of.def)?;
            self.out.foreign.retain(|(_, id)| *id != k.id);
            if k.valid && changed.iter().any(|r| r.values.is_some()) {
                self.out.foreign.push((k.table, k.id));
            }
        }
        Ok(())
    }
}

impl Database {
    /// Index `old` of a table is `new` from now on, also to the foreign keys that refer by it.
    pub(super) async fn refer_by(&self, txn: &Txn, old: u32, new: u32) -> Result<(), Error> {
        let known = Box::pin(Snapshot::newest(txn, self)).await?;
        for k in known.foreign().filter(|k| k.index == old) {
            let by = ForeignKey {
                index: new,
                ..(**k).clone()
            };
            self.put_foreign(txn, &by, Some(k))?;
        }
        Ok(())
    }
}
