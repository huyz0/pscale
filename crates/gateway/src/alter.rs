//! `ALTER TABLE` and what it does to the rows that are there (`ATRewriteTable`).

mod default;
mod moved;
mod rows;

use std::pin::pin;
use std::sync::Arc;

use pscale_catalog::{Altered, Asker, Filled};
use pscale_exec::func::quote_ident;
use pscale_exec::types::Datum;
use pscale_sql::cache::PlanCache;
use pscale_sql::plan::Program;
use pscale_sql::plan::program::Write;
use pscale_sql::utility::{AlterTable, Rename};
use pscale_sql::{Catalog, ColumnDef, MemCatalog, SqlError, TableDef};
use pscale_wire::PgError;

use self::rows::{Casting, Pass, retyping, tested};
use crate::error::Result;
use crate::guc::follow;
use crate::planning::planning;
use crate::session::Session;

impl Session {
    /// `ALTER ... RENAME`.
    pub(crate) async fn rename(&mut self, r: &Rename, notices: &mut Vec<PgError>) -> Result<()> {
        let txn = self.define()?;
        let path = &self.gucs.get().bind.search_path;
        let done = Box::pin(self.db.data.rename(&txn, r, path));
        let notice = self.stop.unless(pin!(done)).await?;
        self.block.define();
        self.tell(notice, notices);
        Ok(())
    }

    /// `ALTER TABLE`.
    pub(crate) async fn alter(&mut self, a: &AlterTable, notices: &mut Vec<PgError>) -> Result<()> {
        if a.may_name_objects() {
            let txn = self.define()?;
            let path = &self.gucs.get().bind.search_path;
            let lock = Box::pin(self.db.data.lock_to_alter(&txn, a, path));
            self.stop.unless(pin!(lock)).await?;
            self.see().await?;
        }
        let txn = self.define()?;
        // A default may read the session's settings.
        self.lend();
        let d = self.gucs.get();
        let seen = self.gucs.seen();
        let value = |c: &ColumnDef| self.fill_of(c);
        let by = Asker {
            path: &d.bind.search_path,
            style: &d.style,
            memory: &self.queries,
            now: Some(self.block.now()),
            user: self.gucs.user(),
            own: &self.block.lent.numbers.own,
            seen: seen.as_deref(),
            value: &value,
        };
        let mut all = Vec::new();
        let altered = Box::pin(self.db.data.alter_table(&txn, a, by, &mut all));
        let altered = self.stop.unless(pin!(altered)).await;
        self.tell(all, notices);
        let altered = altered?;
        self.block.define();
        for one in &altered {
            self.altered(one).await?;
        }
        for (table, key) in altered.iter().flat_map(|a| &a.foreign) {
            Box::pin(self.validate((*table, *key))).await?;
        }
        Ok(())
    }

    /// Does to the rows of a table what is left to be done.
    async fn altered(&mut self, altered: &Altered) -> Result<()> {
        let Altered {
            rewritten,
            filled,
            not_null,
            checks,
            share,
            ..
        } = &altered;
        let untested = filled.is_empty() && not_null.is_empty() && checks.is_empty();
        let untested = untested && share.is_none();
        if rewritten.is_some() || !untested {
            Box::pin(self.go_through_rows(altered)).await?;
        }
        let txn = self.define()?;
        for index in &altered.indexes {
            let (db, by) = (&self.db.data, self.building());
            let built = Box::pin(db.build_index(&txn, (altered.table, *index), by));
            self.stop.unless(pin!(built)).await?;
        }
        Ok(())
    }

    /// Gives every row of a table, which is locked, the values that it is to have now, and tests it.
    async fn go_through_rows(&mut self, altered: &Altered) -> Result<()> {
        let mut seen = self.see().await?;
        let table = seen.catalog.by_id(altered.table).map(Arc::clone);
        let table = table.ok_or_else(|| SqlError::internal("a table that is altered is gone"))?;
        let casts = altered.rewritten.as_ref().filter(|r| !r.casts.is_empty());
        let casts = match casts {
            None => None,
            Some(r) => {
                let (def, set) = retyping(r);
                let (write, params) = self.update_of(&def, &set)?;
                let st = self.statement(&mut seen, params);
                let casts = &r.casts;
                Some(Casting { st, write, casts })
            }
        };
        let tested = tested(&table, altered);
        let (write, params) = self.update_of(&tested, &filling(&tested, &altered.filled))?;
        let st = self.statement(&mut seen, params);
        self.lend();
        let pass = Pass::new(&st, &table, altered, (&tested, &write), casts);
        let done = match pass {
            Ok(mut pass) => pass.run().await,
            Err(e) => Err(e),
        };
        self.take_back();
        done
    }

    /// An `UPDATE` of every row of `table`, whose [`Write::recheck`] says which `CHECK` a row breaks, and
    /// the parameters that its literals became.
    fn update_of(&self, table: &TableDef, set: &str) -> Result<(Arc<Write>, Arc<[Datum]>)> {
        let mut catalog = MemCatalog::new();
        catalog.put(table.clone());
        let sql = format!(
            "UPDATE {}.{} SET {set}",
            quote_ident(&table.schema),
            quote_ident(&table.name),
        );
        let d = self.gucs.get();
        let mut key = self.key.clone();
        key.catalog_version = catalog.version();
        follow(&mut key, d);
        let planned = planning(&sql, || {
            PlanCache::new(0).plan(&catalog, &d.bind, &key, &sql, &self.env())
        })?;
        match &planned.plan.generic.program {
            Program::Write(w) => Ok((Arc::clone(w), planned.params.into())),
            _ => Err(SqlError::internal("an UPDATE that does not write").into()),
        }
    }
}

/// The assignments that give new columns their defaults, or one that changes nothing.
fn filling(table: &TableDef, filled: &[Filled]) -> String {
    let name = |c: &ColumnDef| quote_ident(&c.name);
    if filled.is_empty() {
        let shown = table.columns.iter().find(|c| !c.is_hidden());
        return shown
            .map(name)
            .map_or(String::new(), |c| format!("{c} = {c}"));
    }
    let of = filled.iter().map(|f| name(&table.columns[f.column]));
    let all: Vec<String> = of.map(|c| format!("{c} = DEFAULT")).collect();
    all.join(", ")
}
