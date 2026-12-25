//! The definition of a foreign key.

use std::sync::Arc;

use pscale_catalog::Table;
use pscale_exec::func::quote_ident;
use pscale_sql::TableDef;
use pscale_sql::foreign::ForeignKey;

use crate::directory::schema;
use crate::names::Path;

impl Path {
    /// Foreign key `oid`, as `pg_get_constraintdef` tells it.
    pub(super) fn foreign(&self, oid: u32) -> Option<String> {
        let seen = self.directory.seen()?;
        let mut all = seen.tables();
        let own = |t: &Arc<Table>| {
            let k = t.foreign.iter().find(|k| k.id == oid)?;
            Some((Arc::clone(t), Arc::clone(k)))
        };
        let (table, k): (_, Arc<ForeignKey>) = all.find_map(own)?;
        let to = seen.by_id(k.of)?;
        let columns = |of: &TableDef, all: &[usize]| {
            let names = all.iter().map(|c| quote_ident(&of.columns[*c].name));
            names.collect::<Vec<_>>().join(", ")
        };
        let mut out = format!(
            "FOREIGN KEY ({}) REFERENCES ",
            columns(&table.def, &k.columns)
        );
        let visible = self.directory.relation(&self.schemas, &to.def.name) == Some(k.of);
        self.push_schema(visible, schema(&to.def.schema)?, &mut out);
        out.push_str(&format!(
            "{}({})",
            quote_ident(&to.def.name),
            columns(&to.def, &k.keys)
        ));
        if k.full {
            out.push_str(" MATCH FULL");
        }
        if let Some(a) = k.on_update.name() {
            out.push_str(&format!(" ON UPDATE {a}"));
        }
        if let Some(a) = k.on_delete.name() {
            out.push_str(&format!(" ON DELETE {a}"));
        }
        if !k.set.is_empty() {
            out.push_str(&format!(" ({})", columns(&table.def, &k.set)));
        }
        let rest = [
            (k.deferrable, " DEFERRABLE"),
            (k.deferred, " INITIALLY DEFERRED"),
            (!k.valid, " NOT VALID"),
        ];
        rest.iter().filter(|r| r.0).for_each(|r| out.push_str(r.1));
        Some(out)
    }
}
