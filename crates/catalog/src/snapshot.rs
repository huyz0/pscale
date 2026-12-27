//! The catalog as of one version.

mod defined;
mod read;
mod search;

pub(crate) use self::defined::{Defined, Sequences};
use self::read::{leave_to_parents, read_divisions, read_foreign, share_identities, whole_indexes};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pscale_exec::plan::TableRef;
use pscale_exec::row::{Lacked, Short};
use pscale_sql::cache::Common;
use pscale_sql::foreign::{ForeignKey, RefAction};
use pscale_sql::plan::table_ref;
use pscale_sql::search::SearchIndex;
use pscale_sql::types::SqlType;
use pscale_sql::{CheckDef, ColumnDef, Division, Identity, IndexDef, Place, SequenceDef, TableDef};
use pscale_store::Txn;

use crate::comment::Comments;
use crate::database::is_private;
use crate::divide::Part;
use crate::schema::Schemas;
use crate::sequence::read_sequence;
use crate::stored::{
    ADDED, At, CHECKS, COLUMNS, Cursor, DIVIDED, EVERYWHERE, FOREIGN, HEAPS, INDEXES, PARTS,
    PLACES, SEARCHES, SEQUENCES, TABLES, corrupt,
};
use crate::table::Table;
use crate::view::{Views, named};

use crate::{Database, Error};

use search::search_index;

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
    /// The newest version in it that was committed.
    pub(crate) committed: u64,
    /// What other databases may have the same of.
    pub(crate) defined: Arc<Defined>,
    pub(crate) comments: Arc<Comments>,
}

/// The index of its parent that index `id` of partition `t` is a part of.
fn part_of(t: &Table, id: u32) -> Option<u32> {
    let all = t.part.as_ref()?.indexes.iter();
    { all }.find(|(_, own)| *own == id).map(|(of, _)| *of)
}

impl Snapshot {
    /// The catalog of these tables, for tests and benchmarks.
    pub fn of(version: u64, tables: impl IntoIterator<Item = Table>) -> Snapshot {
        let defined = Defined::of(
            tables.into_iter().map(Arc::new),
            Arc::default(),
            Arc::default(),
            Arc::default(),
        );
        Snapshot {
            version,
            committed: version,
            defined: Arc::new(defined),
            comments: Arc::default(),
        }
    }

    /// The newest version in it that was committed: whatever was defined up to then it knows. That of one which
    /// one transaction sees has a number that says nothing of this.
    pub fn committed(&self) -> u64 {
        self.committed
    }

    /// Whether it is what one transaction sees and not one of the versions that were committed.
    pub fn is_private(&self) -> bool {
        is_private(self.version)
    }

    /// The plans that its database has in common with those whose schema is the same; none if it is what one
    /// transaction sees.
    pub fn plans(&self) -> Option<&Arc<Common>> {
        let room = self.defined.room.as_ref()?;
        Some(self.defined.plans.get_or_init(|| room.set()))
    }

    /// The table `name` in `schema`.
    pub fn find(&self, schema: &str, name: &str) -> Option<&Arc<Table>> {
        self.defined.names.get(schema)?.get(name)
    }

    /// The table with this id.
    pub fn by_id(&self, id: u32) -> Option<&Arc<Table>> {
        self.defined.ids.get(&id)
    }

    /// Its indexes that are not unique, by id, but for those of partitions that are a part of another.
    pub fn plain_indexes(&self) -> impl Iterator<Item = u32> {
        let all = self.defined.ids.values().flat_map(|t| {
            let is_part = |i: &&IndexDef| part_of(t, i.id).is_some();
            t.def.indexes.iter().filter(move |i| !is_part(i))
        });
        all.filter(|i| !i.unique).map(|i| i.id)
    }

    /// The indexes of partitions that are a part of another, each with that, which is of no partition itself.
    pub fn index_parts(&self) -> impl Iterator<Item = (u32, u32)> {
        let parts = self.defined.ids.values().filter_map(|t| t.part.as_ref());
        parts.flat_map(|p| {
            p.indexes.iter().map(|(of, own)| {
                let (mut at, mut of) = (p.parent, *of);
                while let Some(t) = self.by_id(at)
                    && let Some(above) = part_of(t, of)
                {
                    (at, of) = (t.part.as_ref().map_or(0, |p| p.parent), above);
                }
                (*own, of)
            })
        })
    }

    /// The partitions of table `of`, in Postgres's order.
    pub fn parts(&self, of: &Table) -> impl Iterator<Item = &Arc<Table>> {
        let ids = of.def.divided.iter().flat_map(|d| &d.parts);
        ids.filter_map(|id| self.by_id(*id))
    }

    /// The sequence `name` in `schema`.
    pub fn find_sequence(&self, schema: &str, name: &str) -> Option<&Arc<SequenceDef>> {
        self.sequence_by_id(*self.defined.sequences.names.get(schema)?.get(name)?)
    }

    /// The sequence with this id.
    pub fn sequence_by_id(&self, id: u32) -> Option<&Arc<SequenceDef>> {
        self.defined.sequences.ids.get(&id)
    }

    /// Its sequences, by id.
    pub fn sequences(&self) -> impl Iterator<Item = &Arc<SequenceDef>> {
        self.defined.sequences.ids.values()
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
            .defined
            .names
            .get(schema)
            .into_iter()
            .flat_map(BTreeMap::values);
        tables.into_iter().any(|t| t.has_constraint(name))
    }

    /// Its tables, by id.
    pub fn tables(&self) -> impl ExactSizeIterator<Item = &Arc<Table>> {
        self.defined.ids.values()
    }

    /// Table `id` alone.
    pub(crate) fn into_table(self, id: u32) -> Option<Table> {
        let mut defined = Arc::into_inner(self.defined)?;
        defined.names.clear();
        Arc::into_inner(defined.ids.remove(&id)?)
    }

    /// The same catalog under `version`, its planner not told of what is `later` than the rows.
    pub(crate) fn hiding(&self, version: u64, later: &Later) -> Snapshot {
        let mut out = Defined {
            sequences: Arc::clone(&self.defined.sequences),
            views: Arc::clone(&self.defined.views),
            schemas: Arc::clone(&self.defined.schemas),
            ..Defined::default()
        };
        for t in self.tables() {
            let mut shown = Vec::with_capacity(t.def.indexes.len());
            for i in &t.def.indexes {
                if !later.indexes.contains(&(t.def.id, i.id)) {
                    shown.push(i.clone());
                }
            }
            let mut searches = t.searches.clone();
            searches.retain(|i| !later.indexes.contains(&(t.def.id, i.id)));
            let nulls = later.not_null.range((t.def.id, 0)..=(t.def.id, usize::MAX));
            let nulls: Vec<usize> = nulls.map(|n| n.1).collect();
            let all = (shown.len(), searches.len()) == (t.def.indexes.len(), t.searches.len());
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
                    copies: Arc::clone(&t.copies),
                    part: t.part.clone(),
                })
            });
        }
        Snapshot {
            version,
            committed: self.committed,
            defined: Arc::new(out),
            comments: Arc::clone(&self.comments),
        }
    }

    /// Whether `id` is a table, and `p` makes it a partition of one that is divided.
    fn is_part(&self, id: u32, p: &Part) -> bool {
        let parent = self.by_id(p.parent);
        self.by_id(id).is_some() && parent.is_some_and(|t| t.is_divided())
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
        let mut everywhere: Arc<[u64]> = Arc::default();
        if groups.values().any(|g| *g == EVERYWHERE) {
            everywhere = of.list(txn, at).await?.into();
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
        let (mut divided, parts) = read_divisions(txn, db, at, only).await?;
        let (views, mut made) = Views::load(txn, db, (at, only), &mut columns).await?;
        let (mut foreign, mut referred) = read_foreign(txn, db, at, only).await?;
        if only.is_none() {
            leave_to_parents(&foreign, &mut referred, &parts);
        }
        let (sequences, views) = (Arc::new(sequences), Arc::new(views));
        let mut tables = Vec::new();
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
            let divided = divided.remove(&id).map(|by| {
                let mut own = Vec::new();
                for (part, p) in parts.iter().filter(|(_, p)| p.parent == id) {
                    own.push((p.share, *part));
                }
                match by.iter().all(|c| *c < width) {
                    true => {
                        let by = Division::new(by, own);
                        let group = |id| groups.get(&id).copied().unwrap_or(of.home());
                        Ok(Arc::new(match of.is_spread() {
                            true => by.in_groups(group),
                            false => by,
                        }))
                    }
                    false => Err(corrupt()),
                }
            });
            let searches = searches.remove(&id).unwrap_or_default();
            let mut checks = checks.remove(&id).unwrap_or_default();
            checks.sort_by(|a, b| a.name.cmp(&b.name));
            let made = made.remove(&id);
            let made = made.map(|m| Arc::new(named(m, (&schema, &name), &columns)));
            let place = groups.get(&id).copied();
            let def = TableDef {
                id,
                schema,
                name,
                columns,
                primary_key,
                indexes: whole_indexes(&indexes, id, &parts),
                searches: searches.clone(),
                checks,
                rows: None,
                short,
                heap: match divided.is_some() {
                    true => TableRef::DIVIDED,
                    false => heaps.remove(&id).unwrap_or_default(),
                },
                divided: divided.transpose()?,
                made,
                place: match place {
                    Some(EVERYWHERE) => Place::Everywhere,
                    Some(g) if g != of.home() => Place::Group(g),
                    _ => Place::Home,
                },
            };
            tables.push(Table {
                // The planner alone minds that nobody may read it yet.
                rows: TableRef {
                    heap: def.heap,
                    ..table_ref(&def)?
                },
                def: Arc::new(def),
                primary_key_name,
                primary_key_id,
                indexes,
                searches,
                unique_constraints: constraints.remove(&id).unwrap_or_default(),
                foreign: foreign.remove(&id).unwrap_or_default(),
                referred: referred.remove(&id).unwrap_or_default(),
                group: place.filter(|g| *g != EVERYWHERE).unwrap_or(of.home()),
                copies: match place {
                    Some(EVERYWHERE) => Arc::clone(&everywhere),
                    _ => Arc::default(),
                },
                part: parts.get(&id).cloned(),
            });
        }
        share_identities(&mut tables);
        let schemas = match only {
            None => Arc::new(Schemas::load(txn, db, at).await?),
            Some(_) => Arc::default(),
        };
        let mut out = Snapshot {
            version,
            committed: version,
            defined: Arc::new(Defined::of(
                tables.into_iter().map(Arc::new),
                sequences,
                views,
                schemas,
            )),
            comments: Arc::default(),
        };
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
            made.is_empty(),
            identities.is_empty(),
            divided.is_empty(),
            only.is_some() || parts.iter().all(|(id, p)| out.is_part(*id, p)),
        ];
        if left.contains(&false) {
            return Err(corrupt());
        }
        if only.is_none() {
            out.comments = Arc::new(Comments::load(txn, db, at, &out).await?);
        }
        Ok(out)
    }
}
