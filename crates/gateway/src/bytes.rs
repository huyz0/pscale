//! What a table, an index or a database takes of storage, for `pg_relation_size` and its like.
//!
//! It is read in a transaction of its own, as a size is no row that a snapshot has: Postgres asks
//! the file system too.

use pscale_catalog::{Snapshot, Table, key};
use pscale_exec::scalar::regs::Named;
use pscale_exec::scalar::session::SizeOf;
use pscale_exec::types::TypeKind;
use pscale_exec::{ExecError, Result, SqlState};
use pscale_sql::IndexDef;
use pscale_store::{Chunk, Limits, Txn};
use pscale_txn::{BeginOptions, Isolation};

use crate::host::Caller;
use crate::service::Open;
use crate::source::store_error;

/// Where the sizes are asked.
struct Sizes<'a> {
    open: &'a Open,
    catalog: &'a Snapshot,
    /// The name of the database.
    database: &'a str,
    names: &'a Named,
    txn: Txn,
}

impl Sizes<'_> {
    /// The bytes of the keys that begin with `prefix` in `group`.
    async fn under(&self, group: u64, prefix: &[u8]) -> Result<u64> {
        let (lo, hi) = key::all(prefix);
        let (lo, hi) = (
            lo.as_ref().map(Vec::as_slice),
            hi.as_ref().map(Vec::as_slice),
        );
        // A read waits for the commits that this group has not heard of yet, which a size does not.
        if self.open.data.is_spread() {
            let (view, mut few) = (self.txn.look().await.map_err(store_error)?, Chunk::new());
            let at = self.txn.at(group).await.map_err(store_error)?;
            at.scan(view, lo, hi, &mut few).await.map_err(store_error)?;
        }
        self.txn.size_at(group, lo, hi).await.map_err(store_error)
    }

    /// Those of index `index` of a table, or of its rows by the number that they are stored under.
    async fn index(&self, of: &Table, index: u32) -> Result<u64> {
        let mut prefix = Vec::with_capacity(key::PREFIX);
        key::begin(&mut prefix, self.open.data.id(), of.def.id, index);
        self.under(of.group, &prefix).await
    }

    /// Those of the files of a search index; none if this node cannot ask them.
    async fn search(&self, of: &Table, index: u32) -> Option<u64> {
        self.open
            .keeper
            .as_ref()?
            .size((of.def.id, of.def.heap), index)
            .await
    }

    /// Those of all search indexes of a table that can be asked.
    async fn searches(&self, of: &Table) -> u64 {
        let mut all = 0;
        for s in &of.searches {
            all += self.search(of, s.stored_under()).await.unwrap_or(0);
        }
        all
    }

    /// Those of a table and its indexes that keys begin with. What earlier rows took that were left
    /// behind (decision OQ-91) counts for the database alone.
    async fn keys(&self, of: &Table) -> Result<u64> {
        let mut all = self.index(of, of.def.heap).await?;
        for i in &of.indexes {
            all += self.index(of, i.stored_under()).await?;
        }
        Ok(all)
    }

    async fn total(&self, of: &Table) -> Result<u64> {
        Ok(self.keys(of).await? + self.searches(of).await)
    }

    /// Those of all tables, and of what tells of them.
    async fn whole(&self) -> Result<u64> {
        let mut groups: Vec<u64> = { self.catalog.tables() }
            .flat_map(|t| t.groups().iter().copied())
            .collect();
        groups.push(self.open.data.home());
        groups.sort_unstable();
        groups.dedup();
        let mut all = 0;
        for group in groups {
            all += self
                .under(group, &self.open.data.id().to_be_bytes())
                .await?;
        }
        for t in self.catalog.tables() {
            all += self.searches(t).await;
        }
        Ok(all)
    }

    async fn of(&self, of: &SizeOf) -> Result<Option<u64>> {
        let (SizeOf::Relation(id) | SizeOf::Indexes(id) | SizeOf::Total(id)) = *of else {
            let is_this = match of {
                SizeOf::Named(name) if name != self.database => {
                    let e = format!("database \"{name}\" does not exist");
                    return Err(ExecError::new(SqlState::Source("3D000"), e));
                }
                // As `pg_database` has it.
                SizeOf::Database(id) => *id == self.open.data.id() as u32,
                _ => true,
            };
            return Ok(match is_this {
                true => Some(self.whole().await?),
                false => None,
            });
        };
        let Some(table) = self.catalog.table_of(id) else {
            // What has a name but no table is a sequence or a view, or made up as it is read.
            let names = self.names.0.as_ref();
            let has = names.is_some_and(|n| n.name(TypeKind::Regclass, id, &mut String::new()));
            return Ok(has.then_some(0));
        };
        let is_table = table.def.id == id;
        // The rows are in the order of their key, which takes nothing beside them.
        let is_key = table.primary_key_id == Some(id);
        let search = table.searches.iter().find(|s| s.id == id);
        if let Some(s) = search.filter(|_| !matches!(of, SizeOf::Indexes(_))) {
            return Ok(self.search(table, s.stored_under()).await);
        }
        let bytes = match of {
            _ if is_key => 0,
            SizeOf::Indexes(_) if !is_table => 0,
            SizeOf::Relation(_) if is_table => self.index(table, table.def.heap).await?,
            SizeOf::Total(_) if is_table => self.total(table).await?,
            SizeOf::Indexes(_) => {
                let (all, rows) = (
                    self.total(table).await?,
                    self.index(table, table.def.heap).await?,
                );
                all.saturating_sub(rows)
            }
            _ => {
                let index = table.indexes.iter().find(|i| i.id == id);
                let number = index.map_or(id, IndexDef::stored_under);
                self.index(table, number).await?
            }
        };
        Ok(Some(bytes))
    }
}

impl Caller {
    /// [`Host::sizes`](pscale_exec::scalar::session::Host::sizes).
    pub(crate) fn bytes(&self, of: &[SizeOf]) -> Result<Vec<Option<i64>>> {
        if of.is_empty() {
            return Ok(Vec::new());
        }
        self.stop.interrupt.check()?;
        let (open, catalog) = (self.data()?, self.seen()?);
        let style = self.lent.with(|gucs, _| Ok(gucs.get().style.clone()))?;
        let mut opts = BeginOptions::new(Isolation::ReadCommitted);
        opts.read_only = true;
        opts.spread = open.data.is_spread().then(|| open.data.id());
        let txn = open.data.store().begin(opts, Limits::default());
        let sizes = Sizes {
            open: &open,
            catalog: &catalog,
            database: &self.database,
            names: &style.names,
            txn: txn.map_err(store_error)?,
        };
        self.waits(async {
            let mut out = Vec::with_capacity(of.len()); // ALLOC: the rows of a batch
            for of in of {
                let bytes = sizes.of(of).await?;
                out.push(bytes.map(|b| i64::try_from(b).unwrap_or(i64::MAX)));
            }
            Ok(out)
        })
    }
}
