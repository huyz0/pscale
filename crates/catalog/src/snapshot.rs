//! The catalog as of one version.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pscale_exec::plan::TableRef;
use pscale_sql::plan::table_ref;
use pscale_sql::search::{Holds, Method, Options, SearchIndex};
use pscale_sql::types::SqlType;
use pscale_sql::{
    Catalog, CheckDef, ColumnDef, Constraint, Identity, IndexDef, SequenceDef, TableDef,
};
use pscale_store::Txn;

use crate::database::is_private;
use crate::relations::Indexes;
use crate::sequence::read_sequence;
use crate::stored::{
    At, CHECKS, COLUMNS, Cursor, INDEXES, PLACES, SEARCHES, SEQUENCES, TABLES, corrupt,
};
use crate::{Database, Error};

/// A table with what the planner need not know.
#[derive(Debug)]
pub struct Table {
    /// What plans are made from: without the indexes that the reader's snapshot is older than.
    pub def: Arc<TableDef>,
    /// Its columns and key, for the executor and for encoding rows.
    pub rows: TableRef,
    /// The name of its primary key, unless it is keyed by the hidden row id.
    pub primary_key_name: Option<String>,
    /// The id of its primary key, likewise.
    pub primary_key_id: Option<u32>,
    /// Every index, all of which a writer keeps up to date.
    pub indexes: Vec<IndexDef>,
    /// Every search index, which the search service keeps up to date.
    pub searches: Vec<SearchIndex>,
    /// The names of those of its indexes that a `UNIQUE` constraint made.
    pub unique_constraints: BTreeSet<String>,
    /// The group that its rows, its indexes and its lock are in.
    pub group: u64,
}

impl Table {
    /// Whether its key is the hidden row id, its last column.
    pub fn has_row_id(&self) -> bool {
        self.primary_key_name.is_none()
    }
}

/// Every table of a database as of one version.
#[derive(Debug, Default)]
pub struct Snapshot {
    version: u64,
    names: BTreeMap<String, BTreeMap<String, Arc<Table>>>,
    ids: BTreeMap<u32, Arc<Table>>,
    pub(crate) indexes: Indexes,
    sequences: Arc<Sequences>,
}

#[derive(Debug, Default)]
struct Sequences {
    ids: BTreeMap<u32, Arc<SequenceDef>>,
    names: BTreeMap<String, BTreeMap<String, u32>>,
}

impl Snapshot {
    /// The catalog of these tables, for tests and benchmarks.
    pub fn of(version: u64, tables: impl IntoIterator<Item = Table>) -> Snapshot {
        let mut out = Snapshot {
            version,
            ..Snapshot::default()
        };
        tables.into_iter().for_each(|t| out.insert(Arc::new(t)));
        out
    }

    /// Whether it is what one transaction sees and not one of the versions that were committed.
    pub fn is_private(&self) -> bool {
        is_private(self.version)
    }

    /// The table `name` in `schema`.
    pub fn find(&self, schema: &str, name: &str) -> Option<&Arc<Table>> {
        self.names.get(schema)?.get(name)
    }

    /// The table with this id.
    pub fn by_id(&self, id: u32) -> Option<&Arc<Table>> {
        self.ids.get(&id)
    }

    /// The sequence `name` in `schema`.
    pub fn find_sequence(&self, schema: &str, name: &str) -> Option<&Arc<SequenceDef>> {
        self.sequence_by_id(*self.sequences.names.get(schema)?.get(name)?)
    }

    /// The sequence with this id.
    pub fn sequence_by_id(&self, id: u32) -> Option<&Arc<SequenceDef>> {
        self.sequences.ids.get(&id)
    }

    /// Its sequences, by id.
    pub fn sequences(&self) -> impl Iterator<Item = &Arc<SequenceDef>> {
        self.sequences.ids.values()
    }

    /// The newest catalog, with what `txn` itself has defined. Its parts are read one after another,
    /// so it is read again if another definition was committed meanwhile, and only an unchanged
    /// version makes an error one of the catalog.
    pub(crate) async fn newest(txn: &Txn, of: &Database) -> Result<Snapshot, Error> {
        loop {
            let before = of.newest_version(txn).await?;
            let loaded = Box::pin(Snapshot::load(txn, of, At::Latest, None, 0)).await;
            if of.newest_version(txn).await? == before {
                return loaded;
            }
        }
    }

    /// Whether a constraint of a table in `schema` is named `name`. Each has a name of its own in its
    /// table alone, so several may be.
    pub(crate) fn has_constraint(&self, schema: &str, name: &str) -> bool {
        let tables = self
            .names
            .get(schema)
            .into_iter()
            .flat_map(BTreeMap::values);
        tables.into_iter().any(|t| {
            t.primary_key_name.as_deref() == Some(name)
                || t.def.checks.iter().any(|c| c.name == name)
                || t.unique_constraints.contains(name)
        })
    }

    /// Its tables, by id.
    pub fn tables(&self) -> impl ExactSizeIterator<Item = &Arc<Table>> {
        self.ids.values()
    }

    /// Table `id` alone.
    pub(crate) fn into_table(mut self, id: u32) -> Option<Table> {
        self.names.clear();
        Arc::into_inner(self.ids.remove(&id)?)
    }

    fn insert(&mut self, t: Arc<Table>) {
        let schema = self.names.entry(t.def.schema.clone()).or_default();
        schema.insert(t.def.name.clone(), Arc::clone(&t));
        self.ids.insert(t.def.id, t);
    }

    /// The same catalog under `version`, its planner not told of the indexes that `hidden`
    /// picks by table and id.
    pub(crate) fn hiding(&self, version: u64, hidden: impl Fn(u32, u32) -> bool) -> Snapshot {
        let mut out = Snapshot {
            version,
            sequences: Arc::clone(&self.sequences),
            ..Snapshot::default()
        };
        for t in self.tables() {
            let mut shown = Vec::with_capacity(t.indexes.len());
            for i in &t.indexes {
                if !hidden(t.def.id, i.id) {
                    shown.push(i.clone());
                }
            }
            let mut searches = t.searches.clone();
            searches.retain(|i| !hidden(t.def.id, i.id));
            out.insert(
                if (shown.len(), searches.len()) == (t.indexes.len(), t.searches.len()) {
                    Arc::clone(t)
                } else {
                    Arc::new(Table {
                        def: Arc::new(TableDef {
                            indexes: shown,
                            searches,
                            ..(*t.def).clone()
                        }),
                        rows: t.rows.clone(),
                        primary_key_name: t.primary_key_name.clone(),
                        primary_key_id: t.primary_key_id,
                        indexes: t.indexes.clone(),
                        searches: t.searches.clone(),
                        unique_constraints: t.unique_constraints.clone(),
                        group: t.group,
                    })
                },
            );
        }
        out
    }

    /// Reads the catalog of `of` as `at` sees it, or table `only` of it.
    pub(crate) async fn load(
        txn: &Txn,
        of: &Database,
        at: At,
        only: Option<u32>,
        version: u64,
    ) -> Result<Self, Error> {
        let db = of.id();
        let mut groups = BTreeMap::new();
        if of.is_spread() {
            for row in PLACES.all(txn, db, at, only).await?.iter() {
                let mut c = Cursor::new(row);
                groups.insert(c.id()?, c.long()?);
            }
        }
        let mut sequences = Sequences::default();
        let mut identities = BTreeMap::new();
        for row in SEQUENCES.all(txn, db, at, only).await?.iter() {
            let s = read_sequence(row)?;
            if let Some(o) = &s.owner
                && let Some(always) = o.identity
            {
                let sequence = s.id;
                identities.insert((o.table, o.column), Identity { always, sequence });
            }
            let names = sequences.names.entry(s.schema.clone()).or_default();
            names.insert(s.name.clone(), s.id);
            sequences.ids.insert(s.id, Arc::new(s));
        }
        let mut columns: BTreeMap<u32, Vec<ColumnDef>> = BTreeMap::new();
        for row in COLUMNS.all(txn, db, at, only).await?.iter() {
            let mut c = Cursor::new(row);
            let table = c.id()?;
            let all = columns.entry(table).or_default();
            if usize::try_from(c.int()?) != Ok(all.len()) {
                return Err(corrupt());
            }
            all.push(ColumnDef {
                name: c.text()?.into(),
                ty: SqlType::with_typmod(c.id()?, c.int()?),
                not_null: c.flag()?,
                default: c.text_or_null()?,
                identity: identities.remove(&(table, all.len())),
                stats: None,
            });
        }
        let mut indexes: BTreeMap<u32, Vec<IndexDef>> = BTreeMap::new();
        let mut constraints: BTreeMap<u32, BTreeSet<String>> = BTreeMap::new();
        for row in INDEXES.all(txn, db, at, only).await?.iter() {
            let mut c = Cursor::new(row);
            let table = c.id()?;
            let width = columns.get(&table).map_or(0, Vec::len);
            let (id, name, unique) = (c.id()?, c.text()?, c.flag()?);
            if c.flag()? {
                constraints.entry(table).or_default().insert(name.clone());
            }
            indexes.entry(table).or_default().push(IndexDef {
                id,
                name,
                unique,
                columns: c.ordinals(width)?,
            });
        }
        let mut searches: BTreeMap<u32, Vec<SearchIndex>> = BTreeMap::new();
        for row in SEARCHES.all(txn, db, at, only).await?.iter() {
            let mut c = Cursor::new(row);
            let table = c.id()?;
            let width = columns.get(&table).map_or(0, Vec::len);
            let index = search_index(&mut c, width)?;
            searches.entry(table).or_default().push(index);
        }
        let mut checks: BTreeMap<u32, Vec<CheckDef>> = BTreeMap::new();
        for row in CHECKS.all(txn, db, at, only).await?.iter() {
            let mut c = Cursor::new(row);
            checks.entry(c.id()?).or_default().push(CheckDef {
                id: c.id()?,
                name: c.text()?,
                expr: c.text()?,
                valid: c.flag()?,
                no_inherit: c.flag()?,
            });
        }
        let mut out = Snapshot {
            version,
            sequences: Arc::new(sequences),
            ..Snapshot::default()
        };
        for row in TABLES.all(txn, db, at, only).await?.iter() {
            let mut c = Cursor::new(row);
            let id = c.id()?;
            if c.flag()? {
                continue;
            }
            let (schema, name) = (c.text()?, c.text()?);
            let width = usize::try_from(c.int()?).map_err(|_| corrupt())?;
            let (primary_key_id, primary_key_name) = (c.id_or_null()?, c.text_or_null()?);
            let columns = columns.remove(&id).unwrap_or_default();
            if columns.len() != width || primary_key_id.is_some() != primary_key_name.is_some() {
                return Err(corrupt());
            }
            let primary_key = Some(c.ordinals(columns.len())?);
            let indexes = indexes.remove(&id).unwrap_or_default();
            let searches = searches.remove(&id).unwrap_or_default();
            let mut checks = checks.remove(&id).unwrap_or_default();
            checks.sort_by(|a, b| a.name.cmp(&b.name));
            let def = TableDef {
                id,
                schema,
                name,
                columns,
                primary_key,
                indexes: indexes.clone(),
                searches: searches.clone(),
                checks,
                rows: None,
            };
            out.insert(Arc::new(Table {
                rows: table_ref(&def)?,
                def: Arc::new(def),
                primary_key_name,
                primary_key_id,
                indexes,
                searches,
                unique_constraints: constraints.remove(&id).unwrap_or_default(),
                group: groups.get(&id).copied().unwrap_or(of.home()),
            }));
        }
        // What is left belongs to no table.
        let left = [
            columns.is_empty(),
            indexes.is_empty(),
            searches.is_empty(),
            checks.is_empty(),
            identities.is_empty(),
        ];
        if left.contains(&false) {
            return Err(corrupt());
        }
        Ok(out)
    }
}

/// Reads a row of [`SEARCHES`] after its table's id.
fn search_index(c: &mut Cursor, width: usize) -> Result<SearchIndex, Error> {
    let (id, name) = (c.id()?, c.text()?);
    let method = Method::named(&c.text()?).ok_or_else(corrupt)?;
    let (class, columns) = (c.text()?, c.ordinals(width)?);
    let options = Options::of_text(method, &c.text()?).ok_or_else(corrupt)?;
    Ok(SearchIndex {
        id,
        name,
        method,
        holds: Holds::of_class(&class, c.id_or_null()?).ok_or_else(corrupt)?,
        columns,
        options,
    })
}

impl Catalog for Snapshot {
    fn version(&self) -> u64 {
        self.version
    }

    fn table(&self, schema: &str, name: &str) -> Option<Arc<TableDef>> {
        self.find(schema, name).map(|t| Arc::clone(&t.def))
    }

    fn sequence(&self, schema: &str, name: &str) -> Option<u32> {
        self.find_sequence(schema, name).map(|s| s.id)
    }

    fn constraint(&self, table: &TableDef, name: &str) -> Option<Constraint> {
        let of = self.ids.get(&table.id)?;
        let primary = of.primary_key_name.as_deref().unwrap_or_default();
        table.constraint(name, primary, |i| of.unique_constraints.contains(&i.name))
    }

    fn schema_exists(&self, schema: &str) -> bool {
        matches!(schema, "public" | "pg_catalog" | "information_schema")
    }
}
