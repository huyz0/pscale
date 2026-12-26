//! What the binder and planner need to know about a database's schema.
//!
//! `Catalog` is the seam to `pscale-catalog`, which stores the catalog and implements DDL;
//! `MemCatalog` is a plain in-memory one for tests and benchmarks.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::search::SearchIndex;
use crate::types::SqlType;

/// A table's column.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnDef {
    /// Its name.
    pub name: std::sync::Arc<str>,
    /// Its type and modifier.
    pub ty: SqlType,
    /// `NOT NULL`.
    pub not_null: bool,
    /// Whether rows that are read may hold nulls all the same: it became `NOT NULL` after the
    /// snapshot was taken.
    pub old_nulls: bool,
    /// The `DEFAULT` expression as SQL text, bound when an `INSERT` needs it.
    pub default: Option<String>,
    /// If it is an identity column, its sequence.
    pub identity: Option<Identity>,
    /// Statistics, if collected.
    pub stats: Option<ColumnStats>,
}

impl ColumnDef {
    /// Whether no statement can name it: the row id that is the key of a table without a
    /// primary key. Its name is empty, which no identifier is.
    pub fn is_hidden(&self) -> bool {
        self.name.is_empty()
    }

    /// Whether a row that is not told its value has something else than a null there.
    pub fn has_default(&self) -> bool {
        self.default.is_some() || self.identity.is_some()
    }

    /// Whether it is the row id of its table: a dropped column may be null.
    pub fn is_row_id(&self) -> bool {
        self.is_hidden() && self.not_null
    }

    /// The type modifier of a column that was the row id until its table got a primary key: it is as a
    /// dropped one, but none that a statement could ever name.
    pub const FORMER_ROW_ID: i32 = -2;

    /// Whether it was the row id of its table.
    pub fn was_row_id(&self) -> bool {
        self.is_hidden() && self.ty.typmod == Self::FORMER_ROW_ID
    }

    /// Whether no row that is read holds a null there.
    pub fn never_null(&self) -> bool {
        self.not_null && !self.old_nulls
    }
}

/// What an identity column takes its numbers from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    /// `GENERATED ALWAYS`, not `BY DEFAULT`.
    pub always: bool,
    /// The id of its sequence.
    pub sequence: u32,
}

/// Per-column statistics in Postgres's terms (`pg_statistic`).
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnStats {
    /// The fraction of rows that are NULL.
    pub null_frac: f64,
    /// Distinct non-NULL values: positive is a count, negative a fraction of the rows, as
    /// `pg_stats.n_distinct`.
    pub n_distinct: f64,
}

/// A B-tree index on the ordered store.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexDef {
    /// Its id, which the executor uses to read it.
    pub id: u32,
    /// Its name.
    pub name: String,
    /// The indexed columns, by table ordinal, in key order.
    pub columns: Vec<usize>,
    /// Their operator classes, `None` for a type's own: one for each column, or none at all if every one
    /// has its type's.
    pub classes: Vec<Option<&'static str>>,
    /// `UNIQUE` (the primary key is unique and listed separately).
    pub unique: bool,
}

/// A `CHECK` constraint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckDef {
    /// Its id (`pg_constraint.oid`).
    pub id: u32,
    /// Its name.
    pub name: String,
    /// Its condition as SQL text over the table's columns, bound when a write needs it.
    pub expr: String,
    /// Whether the rows from before it are known to pass it.
    pub valid: bool,
    /// `NO INHERIT`.
    pub no_inherit: bool,
}

/// A table.
#[derive(Clone, Debug, PartialEq)]
pub struct TableDef {
    /// Its id (`pg_class.oid`), which the executor uses to read it.
    pub id: u32,
    /// Its schema.
    pub schema: String,
    /// Its name.
    pub name: String,
    /// Its columns in order.
    pub columns: Vec<ColumnDef>,
    /// The primary key's columns by ordinal, if it has one. The rows are stored in its order.
    pub primary_key: Option<Vec<usize>>,
    /// Secondary indexes.
    pub indexes: Vec<IndexDef>,
    /// Search indexes.
    pub searches: Vec<SearchIndex>,
    /// `CHECK` constraints by name, the order in which a row is tested.
    pub checks: Vec<CheckDef>,
    /// The estimated row count (`pg_class.reltuples`), if known.
    pub rows: Option<f64>,
    /// What rows read as that lack its last columns, if any may.
    pub short: Option<Arc<pscale_exec::row::Short>>,
    /// Under which number its rows are stored ([`TableRef::heap`](pscale_exec::plan::TableRef::heap)).
    pub heap: u32,
}

/// A view.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewDef {
    /// Its id (`pg_class.oid`).
    pub id: u32,
    /// Its schema.
    pub schema: String,
    /// Its name.
    pub name: String,
    /// The query it stands for, whose result columns are its columns.
    pub query: String,
    /// The schemas that the names in the query are looked up in, but for those in `stood_for`.
    pub search_path: Vec<String>,
    /// Its columns, which have names of their own; empty for a view that every database has, whose
    /// query names them.
    pub columns: Vec<ViewColumn>,
    /// What each name in the query stood for when the view was made.
    pub stood_for: Vec<StoodFor>,
    /// Its options.
    pub options: ViewOptions,
}

impl ViewDef {
    /// It as if it were a table: what names of its columns stand for, and their defaults.
    pub fn as_table(&self) -> TableDef {
        let column = |c: &ViewColumn| ColumnDef {
            name: Arc::clone(&c.name),
            ty: c.ty,
            not_null: false,
            old_nulls: false,
            default: c.default.clone(),
            identity: None,
            stats: None,
        };
        TableDef {
            id: self.id,
            schema: self.schema.clone(),
            name: self.name.clone(),
            columns: self.columns.iter().map(column).collect(),
            primary_key: None,
            indexes: Vec::new(),
            searches: Vec::new(),
            checks: Vec::new(),
            rows: None,
            short: None,
            heap: self.id,
        }
    }
}

/// A column of a view.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewColumn {
    /// Its name.
    pub name: Arc<str>,
    /// Its type.
    pub ty: SqlType,
    /// What a row inserted through the view has there if it is not told, before the default of the
    /// table's column.
    pub default: Option<String>,
}

/// A relation's name in a stored query. It goes on meaning that relation, and its columns, whatever
/// they are called later.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoodFor {
    /// The schema as written, or nothing.
    pub schema: String,
    /// The name as written.
    pub name: String,
    /// The relation's id.
    pub id: u32,
    /// The names that its columns had, one for each it had: a hidden one's is empty.
    pub columns: Vec<Arc<str>>,
}

/// The options of a view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ViewOptions {
    /// `security_barrier`: kept, though no function of a user's can look at rows that the view hides.
    pub barrier: Option<bool>,
    /// `security_invoker`: kept, though there is one role.
    pub invoker: Option<bool>,
    /// `check_option`.
    pub check: Option<CheckOption>,
}

/// `WITH CHECK OPTION`: a row written through the view must be one that the view has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckOption {
    /// By the view's own condition, and those of the views below that have the option too.
    Local,
    /// By those of all the views below.
    Cascaded,
}

impl CheckOption {
    /// Its name.
    pub fn name(self) -> &'static str {
        match self {
            CheckOption::Local => "local",
            CheckOption::Cascaded => "cascaded",
        }
    }

    /// The option called `name`, whatever its case.
    pub fn named(name: &str) -> Option<Self> {
        { [CheckOption::Local, CheckOption::Cascaded].into_iter() }
            .find(|o| o.name().eq_ignore_ascii_case(name))
    }
}

impl TableDef {
    /// The constraint called `name`, if `primary` is the primary key's and `made` tells which of the
    /// unique indexes a constraint made.
    pub fn constraint(
        &self,
        name: &str,
        primary: &str,
        made: impl Fn(&IndexDef) -> bool,
    ) -> Option<Constraint> {
        let key = |columns: &[usize]| {
            let mut columns = columns.to_vec();
            columns.sort_unstable();
            Constraint::Key(columns)
        };
        if let Some(columns) = &self.primary_key
            && name == primary
        {
            return Some(key(columns));
        }
        let unique = self.indexes.iter().find(|i| i.unique && i.name == name);
        if let Some(i) = unique.filter(|i| made(i)) {
            return Some(key(&i.columns));
        }
        let check = self.checks.iter().any(|c| c.name == name);
        check.then_some(Constraint::Other)
    }
}

/// A constraint, as `ON CONFLICT` may name one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Constraint {
    /// `PRIMARY KEY` or `UNIQUE`, and its columns in the table's order.
    Key(Vec<usize>),
    /// One without an index: `CHECK` or `FOREIGN KEY`.
    Other,
}

/// The catalog as of one version: everything a plan built under it may rely on.
pub trait Catalog {
    /// The catalog version; a plan built under one version is never used under another.
    fn version(&self) -> u64;
    /// The table `name` in `schema`.
    fn table(&self, schema: &str, name: &str) -> Option<Arc<TableDef>>;
    /// The view `name` in `schema`, where a table and a view never share a name.
    fn view(&self, _schema: &str, _name: &str) -> Option<Arc<ViewDef>> {
        None
    }
    /// The table with this id.
    fn table_by_id(&self, _id: u32) -> Option<Arc<TableDef>> {
        None
    }
    /// The view with this id.
    fn view_by_id(&self, _id: u32) -> Option<Arc<ViewDef>> {
        None
    }
    /// The id of whatever relation is called `name` in `schema`, an index too.
    fn relation_id(&self, schema: &str, name: &str) -> Option<u32> {
        let table = self.table(schema, name).map(|t| t.id);
        let view = || self.view(schema, name).map(|v| v.id);
        let sequence = || self.sequence(schema, name);
        table.or_else(view).or_else(sequence)
    }
    /// The schema and the name of the relation with this id, for one that is written back.
    fn name_of(&self, id: u32) -> Option<(String, String)> {
        let table = self.table_by_id(id);
        let table = table.map(|t| (t.schema.clone(), t.name.clone()));
        let view = || self.view_by_id(id);
        table.or_else(|| view().map(|v| (v.schema.clone(), v.name.clone())))
    }
    /// The schema of the sequence with this id.
    fn sequence_schema(&self, _id: u32) -> Option<String> {
        None
    }
    /// The id of the sequence `name` in `schema`.
    fn sequence(&self, _schema: &str, _name: &str) -> Option<u32> {
        None
    }
    /// What constraint of `table` is called `name`.
    fn constraint(&self, table: &TableDef, name: &str) -> Option<Constraint>;
    /// Whether `schema` exists.
    fn schema_exists(&self, schema: &str) -> bool;
    /// A number that is another one once a schema is made, renamed or dropped.
    fn schema_version(&self) -> u64 {
        0
    }
    /// About how many rows `table` has now, if that is known. Asked for the tables of a join when it is
    /// planned and each time its cached plan is used.
    fn rows(&self, table: &TableDef) -> Option<f64> {
        table.rows
    }
}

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
            }],
            rows: None,
            short: None,
            heap: 0,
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
