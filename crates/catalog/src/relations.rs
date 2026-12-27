//! The relations of a catalog by number and by name, its indexes and keys too, which no table's
//! definition is found by.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use pscale_sql::{Catalog, Constraint, Materialized, Needed, TableDef, ViewDef};

use crate::snapshot::Snapshot;
use crate::table::Table;

/// What a relation is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Table,
    Index,
    Sequence,
    View,
    Materialized,
}

/// The table of a view: no relation has this number.
pub(crate) const VIEW: u32 = 1;
/// That of a materialized view, where its name is written: it is a table with that of its own.
const MATERIALIZED: u32 = 2;

impl Kind {
    /// What a command says that needs another kind.
    pub fn unfit(self) -> &'static str {
        match self {
            Kind::Table => "This operation is not supported for tables.",
            Kind::Index => "This operation is not supported for indexes.",
            Kind::Sequence => "This operation is not supported for sequences.",
            Kind::View => "This operation is not supported for views.",
            Kind::Materialized => "This operation is not supported for materialized views.",
        }
    }

    /// What a `DROP` of another kind advises.
    pub fn to_drop(self) -> &'static str {
        match self {
            Kind::Table => "Use DROP TABLE to remove a table.",
            Kind::Index => "Use DROP INDEX to remove an index.",
            Kind::Sequence => "Use DROP SEQUENCE to remove a sequence.",
            Kind::View => "Use DROP VIEW to remove a view.",
            Kind::Materialized => "Use DROP MATERIALIZED VIEW to remove a materialized view.",
        }
    }
}

/// A relation found by its name.
pub(crate) struct Relation {
    pub schema: String,
    pub id: u32,
    /// Its table, which is itself if it is one. Zero for a sequence, [`VIEW`] for a view.
    pub table: u32,
    /// The group that the table is in.
    pub group: u64,
    /// Whether it is a materialized view.
    pub materialized: bool,
}

/// What is written as the table of table `id`.
pub(crate) fn as_table(id: u32, materialized: bool) -> u32 {
    if materialized { MATERIALIZED } else { id }
}

impl Relation {
    /// Relation `id` with what is written as its `table`, and that.
    pub fn table_written(id: u32, table: u32) -> (u32, bool) {
        match table {
            MATERIALIZED => (id, true),
            table => (table, false),
        }
    }

    /// What is written as its table.
    pub fn written(&self) -> u32 {
        as_table(self.table, self.materialized)
    }

    /// Whether it is a table or a materialized view.
    pub fn has_rows(&self) -> bool {
        self.table == self.id
    }

    pub fn kind(&self) -> Kind {
        match self.table {
            _ if self.materialized => Kind::Materialized,
            0 => Kind::Sequence,
            VIEW => Kind::View,
            t if t == self.id => Kind::Table,
            _ => Kind::Index,
        }
    }

    pub fn is_table(&self) -> bool {
        self.kind() == Kind::Table
    }
}

/// A schema and a name in it.
type Place<'a> = (&'a str, &'a str);

/// The indexes and keys by name and by number, made for the first that asks for one. Everybody
/// who reads this version of the catalog shares them.
#[derive(Debug, Default)]
pub(crate) struct Indexes(OnceLock<Made>);

#[derive(Debug, Default)]
struct Made {
    /// The table of each, whose schema is its schema too, and its name.
    names: BTreeMap<u32, (u32, Box<str>)>,
    ids: BTreeMap<String, BTreeMap<Box<str>, u32>>,
}

impl Made {
    fn of(catalog: &Snapshot) -> Made {
        let mut all = Made::default();
        for t in catalog.tables() {
            let ids = all.ids.entry(t.def.schema.clone()).or_default();
            let key = t.primary_key_id.zip(t.primary_key_name.as_deref());
            let indexes = t.indexes.iter().map(|i| (i.id, &*i.name));
            let searches = t.searches.iter().map(|i| (i.id, &*i.name));
            for (id, name) in key.into_iter().chain(indexes).chain(searches) {
                ids.insert(name.into(), id);
                all.names.insert(id, (t.def.id, name.into()));
            }
        }
        all
    }
}

impl Snapshot {
    /// The view with this id.
    pub fn view_with(&self, id: u32) -> Option<&Arc<ViewDef>> {
        self.defined.views.by_id(id)
    }

    /// Its views, by id.
    pub fn views(&self) -> impl ExactSizeIterator<Item = &Arc<ViewDef>> {
        self.defined.views.all()
    }

    /// Its materialized views, by id.
    pub fn materialized(&self) -> impl Iterator<Item = &Arc<Materialized>> {
        self.tables().filter_map(|t| t.def.made.as_ref())
    }

    /// What is stored of queries: its views, and the views that the rows of its materialized ones are of.
    pub fn queries(&self) -> impl Iterator<Item = &ViewDef> {
        let views = self.views().map(|v| &**v);
        views.chain(self.materialized().map(|m| &m.view))
    }

    /// The view or materialized view with this id.
    pub fn stored_query(&self, id: u32) -> Option<&ViewDef> {
        let made = || Some(&self.by_id(id)?.def.made.as_ref()?.view);
        self.defined.views.by_id(id).map(|v| &**v).or_else(made)
    }

    /// What the query of view or materialized view `id` needs of which relations of the database, in their order.
    pub fn view_needs(&self, id: u32) -> &[(u32, Needed)] {
        self.defined.views.needs(id)
    }

    fn indexes(&self) -> &Made {
        self.defined.indexes.0.get_or_init(|| Made::of(self))
    }

    /// The table, sequence, view, index or key that is called `name` in `schema`.
    pub fn relation(&self, schema: &str, name: &str) -> Option<u32> {
        let table = self.find(schema, name).map(|t| t.def.id);
        let found = table.or_else(|| self.find_sequence(schema, name).map(|s| s.id));
        let found = found.or_else(|| self.defined.views.find(schema, name).map(|v| v.id));
        found.or_else(|| self.indexes().ids.get(schema)?.get(name).copied())
    }

    /// The table `id`, or the one that the index or key `id` is of.
    pub fn table_of(&self, id: u32) -> Option<&Arc<Table>> {
        let own = self.by_id(id);
        own.or_else(|| self.by_id(self.indexes().names.get(&id)?.0))
    }

    /// The schema and the name of the table, sequence, view, index or key `id`.
    pub fn relation_name(&self, id: u32) -> Option<Place<'_>> {
        if let Some(t) = self.by_id(id) {
            return Some((&t.def.schema, &t.def.name));
        }
        if let Some(s) = self.sequence_by_id(id) {
            return Some((&s.schema, &s.name));
        }
        if let Some(v) = self.defined.views.by_id(id) {
            return Some((&v.schema, &v.name));
        }
        let (table, name) = self.indexes().names.get(&id)?;
        Some((&self.by_id(*table)?.def.schema, name))
    }
}

impl Catalog for Snapshot {
    fn name_of(&self, id: u32) -> Option<(String, String)> {
        let (schema, name) = self.relation_name(id)?;
        Some((schema.to_string(), name.to_string()))
    }

    fn version(&self) -> u64 {
        self.version
    }

    fn table(&self, schema: &str, name: &str) -> Option<Arc<TableDef>> {
        let all = self.defined.planned().names.get(schema)?;
        all.get(name).map(|t| Arc::clone(&t.def))
    }

    fn view(&self, schema: &str, name: &str) -> Option<Arc<ViewDef>> {
        self.defined.views.find(schema, name).cloned()
    }

    fn table_by_id(&self, id: u32) -> Option<Arc<TableDef>> {
        let all = &self.defined.planned().ids;
        all.get(&id).map(|t| Arc::clone(&t.def))
    }

    fn view_by_id(&self, id: u32) -> Option<Arc<ViewDef>> {
        self.view_with(id).cloned()
    }

    fn relation_id(&self, schema: &str, name: &str) -> Option<u32> {
        self.relation(schema, name)
    }

    fn sequence_schema(&self, id: u32) -> Option<String> {
        self.sequence_by_id(id).map(|s| s.schema.clone())
    }

    fn sequence(&self, schema: &str, name: &str) -> Option<u32> {
        self.find_sequence(schema, name).map(|s| s.id)
    }

    fn constraint(&self, table: &TableDef, name: &str) -> Option<Constraint> {
        let of = self.by_id(table.id)?;
        let primary = of.primary_key_name.as_deref().unwrap_or_default();
        let made = table.constraint(name, primary, |i| of.unique_constraints.contains(&i.name));
        made.or_else(|| {
            let foreign = of.foreign.iter().any(|k| k.name == name);
            foreign.then_some(Constraint::Other)
        })
    }

    fn schema_version(&self) -> u64 {
        self.schema_set().number()
    }

    fn schema_exists(&self, schema: &str) -> bool {
        self.has_schema(schema)
    }
}
