//! The catalog as of one version.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pscale_exec::plan::TableRef;
use pscale_exec::row::{Lacked, Short};
use pscale_sql::foreign::{ForeignKey, RefAction};
use pscale_sql::plan::table_ref;
use pscale_sql::search::{Holds, Method, Options, SearchIndex};
use pscale_sql::types::SqlType;
use pscale_sql::{CheckDef, ColumnDef, Identity, IndexDef, SequenceDef, TableDef};
use pscale_store::Txn;

use crate::comment::Comments;
use crate::database::is_private;
use crate::relations::Indexes;
use crate::schema::Schemas;
use crate::sequence::read_sequence;
use crate::stored::{
    ADDED, At, CHECKS, COLUMNS, Cursor, FOREIGN, HEAPS, INDEXES, PLACES, SEARCHES, SEQUENCES,
    TABLES, corrupt,
};
use crate::view::Views;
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
    /// Its foreign keys.
    pub foreign: Vec<Arc<ForeignKey>>,
    /// Those that refer to it, its own among them.
    pub referred: Vec<Arc<ForeignKey>>,
    /// The group that its rows, its indexes and its lock are in.
    pub group: u64,
}

impl Table {
    /// Whether its key is the hidden row id.
    pub fn has_row_id(&self) -> bool {
        self.primary_key_name.is_none()
    }

    /// Whether a constraint of it is called `name`.
    pub fn has_constraint(&self, name: &str) -> bool {
        self.primary_key_name.as_deref() == Some(name)
            || self.unique_constraints.contains(name)
            || self.def.checks.iter().any(|c| c.name == name)
            || self.foreign.iter().any(|k| k.name == name)
    }

    /// The place of the hidden row id among its columns, if it has one: the last when the table was
    /// made.
    pub fn row_id(&self) -> Option<usize> {
        let key = self.rows.primary_key.first();
        key.copied().filter(|_| self.has_row_id())
    }

    /// The number of the column at `ordinal` (`attnum`), from 1 on: a row id has none.
    pub fn attnum(&self, ordinal: usize) -> i16 {
        let row_ids = { self.def.columns[..ordinal].iter() }.filter(|c| c.was_row_id());
        let own = self.row_id().is_some_and(|id| id < ordinal);
        (ordinal + 1 - usize::from(own) - row_ids.count()) as i16
    }

    /// The columns that a statement can name or once could, with their ordinals: all but the row
    /// id. A dropped one keeps its place, and has no name.
    pub fn attributes(&self) -> impl Iterator<Item = (usize, &ColumnDef)> {
        let (id, all) = (self.row_id(), self.def.columns.iter().enumerate());
        all.filter(move |(i, c)| Some(*i) != id && !c.was_row_id())
    }
}

/// What was made after the snapshot that rows are read in, so that it does not hold for them.
#[derive(Debug, Default)]
pub(crate) struct Later {
    /// Indexes and search indexes, by table and id: they may lack rows.
    pub indexes: BTreeSet<(u32, u32)>,
    /// `NOT NULL`s, by table and ordinal.
    pub not_null: BTreeSet<(u32, usize)>,
    /// Tables whose rows were all written anew: none of those now there was.
    pub heaps: BTreeSet<u32>,
}

/// Every table of a database as of one version.
#[derive(Debug, Default)]
pub struct Snapshot {
    pub(crate) version: u64,
    names: BTreeMap<String, BTreeMap<String, Arc<Table>>>,
    ids: BTreeMap<u32, Arc<Table>>,
    pub(crate) indexes: Indexes,
    sequences: Arc<Sequences>,
    pub(crate) views: Arc<Views>,
    pub(crate) comments: Arc<Comments>,
    pub(crate) schemas: Arc<Schemas>,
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
    pub fn has_constraint(&self, schema: &str, name: &str) -> bool {
        let tables = self
            .names
            .get(schema)
            .into_iter()
            .flat_map(BTreeMap::values);
        tables.into_iter().any(|t| t.has_constraint(name))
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

    /// The same catalog under `version`, its planner not told of what is `later` than the rows.
    pub(crate) fn hiding(&self, version: u64, later: &Later) -> Snapshot {
        let mut out = Snapshot {
            version,
            sequences: Arc::clone(&self.sequences),
            views: Arc::clone(&self.views),
            comments: Arc::clone(&self.comments),
            schemas: Arc::clone(&self.schemas),
            ..Snapshot::default()
        };
        for t in self.tables() {
            let mut shown = Vec::with_capacity(t.indexes.len());
            for i in &t.indexes {
                if !later.indexes.contains(&(t.def.id, i.id)) {
                    shown.push(i.clone());
                }
            }
            let mut searches = t.searches.clone();
            searches.retain(|i| !later.indexes.contains(&(t.def.id, i.id)));
            let nulls = later.not_null.range((t.def.id, 0)..=(t.def.id, usize::MAX));
            let nulls: Vec<usize> = nulls.map(|n| n.1).collect();
            let all = (shown.len(), searches.len()) == (t.indexes.len(), t.searches.len());
            let gone = later.heaps.contains(&t.def.id);
            out.insert(if all && nulls.is_empty() && !gone {
                Arc::clone(t)
            } else {
                let (mut columns, mut rows) = (t.def.columns.clone(), t.rows.clone());
                for at in nulls {
                    columns[at].old_nulls = true;
                    rows.columns[at].nullable = true;
                }
                if gone {
                    rows.heap = TableRef::LATER;
                }
                Arc::new(Table {
                    def: Arc::new(TableDef {
                        columns,
                        indexes: shown,
                        searches,
                        heap: rows.heap,
                        ..(*t.def).clone()
                    }),
                    rows,
                    primary_key_name: t.primary_key_name.clone(),
                    primary_key_id: t.primary_key_id,
                    indexes: t.indexes.clone(),
                    searches: t.searches.clone(),
                    unique_constraints: t.unique_constraints.clone(),
                    foreign: t.foreign.clone(),
                    referred: t.referred.clone(),
                    group: t.group,
                })
            });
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
                old_nulls: false,
                default: c.text_or_null()?,
                identity: identities.remove(&(table, all.len())),
                stats: None,
            });
        }
        let mut added: BTreeMap<u32, (usize, Vec<Lacked>)> = BTreeMap::new();
        for row in ADDED.all(txn, db, at, only).await?.iter() {
            let mut c = Cursor::new(row);
            let table = c.id()?;
            let at = usize::try_from(c.int()?).map_err(|_| corrupt())?;
            let (kept, lacked) = added.entry(table).or_insert((at, Vec::new()));
            if at != *kept + lacked.len() {
                return Err(corrupt());
            }
            let value = c.bytes_or_null()?;
            lacked.push(value.map_or(Ok(Lacked::None), |v| Lacked::of(&v))?);
        }
        let mut heaps = BTreeMap::new();
        for row in HEAPS.all(txn, db, at, only).await?.iter() {
            let mut c = Cursor::new(row);
            heaps.insert(c.id()?, c.id()?);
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
            let (of, classes) = c.keys(width)?;
            indexes.entry(table).or_default().push(IndexDef {
                id,
                name,
                unique,
                columns: of,
                classes,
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
        let views = Views::load(txn, db, (at, only), &mut columns).await?;
        let (mut foreign, mut referred) = read_foreign(txn, db, at, only).await?;
        let mut out = Snapshot {
            version,
            sequences: Arc::new(sequences),
            views: Arc::new(views),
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
            let short = added.remove(&id).map(|(kept, lacked)| {
                let all = kept + lacked.len() == width;
                all.then(|| Short::new(kept, lacked)).ok_or_else(corrupt)
            });
            let short = short.transpose()?.transpose()?.map(Arc::new);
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
                short,
                heap: heaps.remove(&id).unwrap_or_default(),
            };
            out.insert(Arc::new(Table {
                rows: table_ref(&def)?,
                def: Arc::new(def),
                primary_key_name,
                primary_key_id,
                indexes,
                searches,
                unique_constraints: constraints.remove(&id).unwrap_or_default(),
                foreign: foreign.remove(&id).unwrap_or_default(),
                referred: referred.remove(&id).unwrap_or_default(),
                group: groups.get(&id).copied().unwrap_or(of.home()),
            }));
        }
        // What is left belongs to no table.
        let left = [
            columns.is_empty(),
            indexes.is_empty(),
            searches.is_empty(),
            checks.is_empty(),
            foreign.is_empty(),
            only.is_some() || referred.is_empty(),
            added.is_empty(),
            heaps.is_empty(),
            identities.is_empty(),
        ];
        if left.contains(&false) {
            return Err(corrupt());
        }
        if only.is_none() {
            out.schemas = Arc::new(Schemas::load(txn, db, at).await?);
            out.comments = Arc::new(Comments::load(txn, db, at, &out).await?);
        }
        Ok(out)
    }
}

/// Foreign keys by one of their tables.
type ByTable = BTreeMap<u32, Vec<Arc<ForeignKey>>>;

/// The foreign keys by the table whose rows refer, and by the one referred to: of table `only` just those
/// that it has.
async fn read_foreign(
    txn: &Txn,
    db: u64,
    at: At,
    only: Option<u32>,
) -> Result<(ByTable, ByTable), Error> {
    let (mut own, mut referred) = (ByTable::new(), ByTable::new());
    for row in FOREIGN.all(txn, db, at, only).await?.iter() {
        let mut c = Cursor::new(row);
        let action = |s: String| RefAction::of_letter(&s).ok_or_else(corrupt);
        let k = Arc::new(ForeignKey {
            table: c.id()?,
            id: c.id()?,
            name: c.text()?,
            columns: c.ordinals(usize::MAX)?,
            of: c.id()?,
            keys: c.ordinals(usize::MAX)?,
            index: c.id()?,
            full: c.flag()?,
            on_update: action(c.text()?)?,
            on_delete: action(c.text()?)?,
            set: c.ordinals(usize::MAX)?,
            deferrable: c.flag()?,
            deferred: c.flag()?,
            valid: c.flag()?,
        });
        referred.entry(k.of).or_default().push(Arc::clone(&k));
        own.entry(k.table).or_default().push(k);
    }
    // They are looked after by age, whatever tables they are of.
    referred.values_mut().for_each(|v| v.sort_by_key(|k| k.id));
    Ok((own, referred))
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
