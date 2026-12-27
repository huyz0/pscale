//! A catalog in memory.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::{Catalog, Constraint, TableDef};

/// An in-memory catalog.
#[derive(Clone, Debug, Default)]
pub struct MemCatalog {
    version: u64,
    /// By schema, then name: a lookup by `&str` allocates nothing.
    tables: BTreeMap<String, BTreeMap<String, Arc<TableDef>>>,
}

impl MemCatalog {
    /// An empty catalog at version 1 with the `public` schema.
    pub fn new() -> Self {
        MemCatalog {
            version: 1,
            tables: BTreeMap::new(),
        }
    }

    /// Adds or replaces a table, moving to the next version.
    pub fn put(&mut self, table: TableDef) {
        self.version += 1;
        self.tables
            .entry(table.schema.clone())
            .or_default()
            .insert(table.name.clone(), Arc::new(table));
    }

    /// Removes a table, moving to the next version.
    pub fn drop_table(&mut self, schema: &str, name: &str) -> bool {
        self.version += 1;
        let Some(in_schema) = self.tables.get_mut(schema) else {
            return false;
        };
        let removed = in_schema.remove(name).is_some();
        if in_schema.is_empty() {
            self.tables.remove(schema);
        }
        removed
    }

    /// The next free table or index id.
    pub fn next_id(&self) -> u32 {
        let top = self
            .tables
            .values()
            .flat_map(BTreeMap::values)
            .flat_map(|t| std::iter::once(t.id).chain(t.indexes.iter().map(|i| i.id)))
            .max()
            .unwrap_or(16_383);
        top + 1
    }
}

impl Catalog for MemCatalog {
    fn version(&self) -> u64 {
        self.version
    }

    fn table(&self, schema: &str, name: &str) -> Option<Arc<TableDef>> {
        self.tables.get(schema)?.get(name).cloned()
    }

    /// Schemas only come here.
    fn schema_version(&self) -> u64 {
        self.tables.len() as u64
    }

    fn constraint(&self, table: &TableDef, name: &str) -> Option<Constraint> {
        table.constraint(name, &format!("{}_pkey", table.name), |_| true)
    }

    fn schema_exists(&self, schema: &str) -> bool {
        matches!(schema, "public" | "pg_catalog" | "information_schema")
            || self.tables.contains_key(schema)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn schemas_exist_built_in_or_by_their_tables() {
        let mut c = MemCatalog::new();
        assert!(c.schema_exists("public") && c.schema_exists("pg_catalog"));
        assert!(!c.schema_exists("s2"));
        c.apply_ddl("create schema s2; create table s2.t (a int4)")
            .expect("ddl");
        assert!(c.schema_exists("s2"));
        assert!(c.drop_table("s2", "t") && !c.drop_table("s2", "t"));
        assert!(!c.schema_exists("s2") && c.schema_exists("public"));
    }

    use super::*;
    use crate::catalog::{ColumnDef, IndexDef};
    use crate::types::{INT4, SqlType};

    fn t(name: &str, id: u32) -> TableDef {
        TableDef {
            id,
            schema: "public".into(),
            name: name.into(),
            columns: vec![ColumnDef {
                name: "a".into(),
                ty: SqlType::new(INT4),
                not_null: true,
                old_nulls: false,
                default: None,
                identity: None,
                stats: None,
            }],
            primary_key: Some(vec![0]),
            searches: Vec::new(),
            checks: Vec::new(),
            indexes: vec![IndexDef {
                id: id + 1,
                name: format!("{name}_i"),
                columns: vec![0],
                classes: Vec::new(),
                unique: false,
                moved: 0,
            }],
            rows: None,
            short: None,
            heap: 0,
            divided: None,
            made: None,
            place: crate::catalog::Place::Home,
        }
    }

    #[test]
    fn versions_move_on_every_change() {
        let mut c = MemCatalog::new();
        assert_eq!(c.next_id(), 16_384);
        c.put(t("x", 20_000));
        assert_eq!((c.version(), c.next_id()), (2, 20_002));
        assert!(c.table("public", "x").is_some());
        assert!(c.table("other", "x").is_none());
        assert!(c.schema_exists("public") && !c.schema_exists("nope"));
        assert!(c.drop_table("public", "x"));
        assert!(!c.drop_table("public", "x"));
        assert_eq!(c.version(), 4);
    }
}
