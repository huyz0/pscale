//! A database's catalog with what every database has.

use std::sync::Arc;

use pscale_catalog::Snapshot;
use pscale_sql::{Catalog, Constraint, TableDef, ViewDef};

use crate::objects;
use crate::reader::is_system;

/// The relations of a database and the system's.
#[derive(Clone, Copy, Debug)]
pub struct Whole<'a>(pub &'a Snapshot);

impl Catalog for Whole<'_> {
    fn version(&self) -> u64 {
        self.0.version()
    }

    fn table(&self, schema: &str, name: &str) -> Option<Arc<TableDef>> {
        let system = match schema {
            "pg_catalog" | "information_schema" => crate::table(schema, name),
            _ => None,
        };
        system.or_else(|| self.0.table(schema, name))
    }

    fn view(&self, schema: &str, name: &str) -> Option<Arc<ViewDef>> {
        match schema {
            "pg_catalog" | "information_schema" => crate::view(schema, name),
            "pscale" => { self.0.view(schema, name) }.or_else(|| crate::own_view(name)),
            _ => self.0.view(schema, name),
        }
    }

    // Those of the system are not asked for by their numbers.
    fn table_by_id(&self, id: u32) -> Option<Arc<TableDef>> {
        self.0.table_by_id(id)
    }

    fn view_by_id(&self, id: u32) -> Option<Arc<ViewDef>> {
        self.0.view_by_id(id)
    }

    fn relation_id(&self, schema: &str, name: &str) -> Option<u32> {
        let system = || {
            let table = crate::table(schema, name).map(|t| t.id);
            table.or_else(|| Some(crate::view(schema, name)?.id))
        };
        match schema {
            "pg_catalog" | "information_schema" => system(),
            _ => self.0.relation_id(schema, name),
        }
    }

    fn name_of(&self, id: u32) -> Option<(String, String)> {
        if !is_system(id.into()) {
            return self.0.name_of(id);
        }
        let o = objects::relations().get(id)?;
        let schema = objects::schemas().get(o.schema)?;
        Some((schema.name.to_string(), o.name.to_string()))
    }

    fn sequence_schema(&self, id: u32) -> Option<String> {
        self.0.sequence_schema(id)
    }

    fn sequence(&self, schema: &str, name: &str) -> Option<u32> {
        self.0.sequence(schema, name)
    }

    fn constraint(&self, table: &TableDef, name: &str) -> Option<Constraint> {
        self.0.constraint(table, name)
    }

    fn schema_version(&self) -> u64 {
        self.0.schema_version()
    }

    fn schema_exists(&self, schema: &str) -> bool {
        self.0.schema_exists(schema)
    }
}
