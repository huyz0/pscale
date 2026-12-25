//! One database's catalog: its cached version, its ids, and the catalog a statement plans with.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use pscale_exec::types::Datum;
use pscale_exec::{ExecError, SqlState};
use pscale_sql::{Catalog, SqlError};
use pscale_store::{Limits, Sight, Start, Store, StoreError, Txn};
use pscale_txn::{BeginOptions, Isolation, LockMode, SPREAD, TxnError, View};

use crate::Error;
use crate::numbers::Numbers;
use crate::snapshot::Snapshot;
use crate::stored::{
    At, CHECKS, Cursor, FIRST_ID, FORMAT, INDEXES, PLACES, SEARCHES, SEQUENCES, STATES, TABLES,
    VERSION, id_datum,
};

/// The groups that the tables of a database that is spread may lie in.
#[derive(Clone, Debug, Default)]
pub struct Groups {
    /// Their numbers, the anchor's too.
    pub all: Vec<u64>,
    /// Whether tables that name none go to all of them in turn, by their ids, and not to the
    /// anchor's.
    pub in_turn: bool,
}

/// A database of one group, its anchor; if it is spread, tables can lie in others. One value per database and term of the group: it hands out the ids.
pub struct Database {
    id: u64,
    store: Store,
    groups: Groups,
    /// The next table or index id. An id that a rolled back transaction took is not returned.
    next_id: AtomicU32,
    /// The newest version loaded.
    cached: Mutex<Arc<Snapshot>>,
    /// Held while a version is read, so that sessions which meet a new one share its copy.
    loading: tokio::sync::Mutex<()>,
    version_key: Vec<u8>,
    /// How far its sequences are.
    pub(crate) numbers: Numbers,
}

/// Versions of catalogs only one transaction sees, from the top down: no commit timestamp
/// reaches them, and no two are equal.
static PRIVATE: AtomicU64 = AtomicU64::new(u64::MAX);

fn no_more_ids() -> Error {
    ExecError::new(
        SqlState::ProgramLimitExceeded,
        "the database has given out every table and index id",
    )
    .into()
}

fn private_version() -> u64 {
    PRIVATE.fetch_sub(1, Ordering::Relaxed)
}

/// Whether `version` is one of those.
pub(crate) fn is_private(version: u64) -> bool {
    version > PRIVATE.load(Ordering::Relaxed)
}

impl Database {
    /// Opens database `id` of a server with one group, reading its catalog.
    pub async fn open(store: Store, id: u64) -> Result<Self, Error> {
        Self::open_among(store, id, Groups::default()).await
    }

    /// Opens database `id` of a server with `groups`; `store` is its anchor.
    pub async fn open_among(store: Store, id: u64, groups: Groups) -> Result<Self, Error> {
        let db = Database {
            id,
            store,
            groups,
            next_id: AtomicU32::new(FIRST_ID),
            cached: Mutex::default(),
            loading: tokio::sync::Mutex::default(),
            version_key: VERSION.key(id, &[Datum::Int4(1)])?,
            numbers: Numbers::default(),
        };
        let txn = db.reader()?;
        if let Some(row) = VERSION.latest(&txn, id, &[Datum::Int4(1)]).await? {
            let mut c = Cursor::new(row);
            c.int()?;
            let format = c.int()?;
            if format != FORMAT {
                let message = format!("catalog format {format} is not supported");
                return Err(ExecError::new(SqlState::DataCorrupted, message).into());
            }
        }
        let mut last = FIRST_ID - 1;
        for row in TABLES.all(&txn, id, At::Latest, None).await?.iter() {
            let mut c = Cursor::new(row);
            last = last.max(c.id()?);
            if !c.flag()? {
                c.text()?;
                c.text()?;
                c.int()?;
                last = last.max(c.id_or_null()?.unwrap_or(0));
            }
        }
        for kind in [INDEXES, SEARCHES, CHECKS, SEQUENCES] {
            for row in kind.all(&txn, id, At::Latest, None).await?.iter() {
                let mut c = Cursor::new(row);
                c.id()?;
                last = last.max(c.id()?);
            }
        }
        for row in STATES.all(&txn, id, At::Latest, None).await?.iter() {
            last = last.max(Cursor::new(row).id()?);
        }
        let next = last.checked_add(1).ok_or_else(no_more_ids)?;
        db.next_id.store(next, Ordering::Relaxed);
        Ok(db)
    }

    /// Its id, with which all its keys begin.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Whether its tables may lie in other groups than its anchor.
    pub fn is_spread(&self) -> bool {
        self.id & SPREAD != 0
    }

    /// The commit that changed the catalog last.
    pub(crate) async fn newest_version(&self, txn: &Txn) -> Result<u64, Error> {
        Ok(txn.newest_version(&self.version_key).await?.as_u64())
    }

    /// Its anchor: the group with its catalog, and with every table that is not elsewhere.
    pub fn home(&self) -> u64 {
        self.store.group_id()
    }

    /// The group for new table `id`, which its definition may have `named`.
    pub(crate) fn place(&self, id: u32, named: Option<u64>) -> Result<u64, Error> {
        let bad = |e: String| SqlError::new(pscale_sql::SqlState::INVALID_PARAMETER_VALUE, e);
        let Groups { all, in_turn } = &self.groups;
        match named {
            Some(g) if g == self.home() => Ok(g),
            Some(_) if !self.is_spread() => {
                let e = bad("the database is not spread over groups".into());
                Err(e
                    .with_hint("CREATE DATABASE ... WITH spread = true makes one that is.")
                    .into())
            }
            Some(g) if !all.contains(&g) => Err(bad(format!("the server has no group {g}")).into()),
            Some(g) => Ok(g),
            None if *in_turn && self.is_spread() && !all.is_empty() => {
                Ok(all[id as usize % all.len()])
            }
            None => Ok(self.home()),
        }
    }

    /// The group of table `id` as the newest catalog and this transaction have it.
    pub(crate) async fn group_of(&self, txn: &Txn, id: u32) -> Result<u64, Error> {
        if !self.is_spread() {
            return Ok(self.home());
        }
        let row = PLACES.latest(txn, self.id, &[id_datum(id)]).await?;
        row.map_or(Ok(self.home()), |row| {
            let mut c = Cursor::new(row);
            c.id()?;
            c.long()
        })
    }

    /// The group of table `id` if the catalog kept here has the table: what is told without
    /// reading. A table never changes its group, and no other gets its id.
    pub fn known_group(&self, id: u32) -> Option<u64> {
        if !self.is_spread() {
            return Some(self.home());
        }
        self.cached().by_id(id).map(|t| t.group)
    }

    /// The store of its anchor.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// An id for a new table or index.
    pub(crate) fn take_id(&self) -> Result<u32, Error> {
        let next = |id: u32| id.checked_add(1);
        self.next_id
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, next)
            .map_err(|_| no_more_ids())
    }

    /// Marks the catalog changed by `txn`: the commit makes a new version.
    pub(crate) fn bump(&self, txn: &Txn) -> Result<(), Error> {
        VERSION.put(txn, self.id, &[Datum::Int4(1), Datum::Int4(FORMAT)])
    }

    /// Takes the lock on table `id` that `mode` asks for: `Share` to write its rows,
    /// `NoKeyUpdate` to add an index, `Update` to drop it. It lies in the table's `group`.
    pub async fn lock_table(
        &self,
        txn: &Txn,
        (id, group): (u32, u64),
        mode: LockMode,
    ) -> Result<(), Error> {
        let key = TABLES.key(self.id, &[id_datum(id)])?;
        if group == self.home() {
            txn.lock_object(&key, mode).await?;
            return Ok(());
        }
        self.lock_elsewhere(txn, group, (&key, mode), None).await?;
        Ok(())
    }

    /// [`Database::lock_table`] of one in another group for a statement that has a `view` already,
    /// and what is under `row` there: both are asked for at once. None if that view does not do now
    /// that the lock is there; the statement takes another then.
    pub async fn lock_table_and_read(
        &self,
        txn: &Txn,
        (id, group): (u32, u64),
        mode: LockMode,
        row: (View, &[u8], Option<LockMode>),
    ) -> Result<Option<Option<Vec<u8>>>, Error> {
        let key = TABLES.key(self.id, &[id_datum(id)])?;
        self.lock_elsewhere(txn, group, (&key, mode), Some(row))
            .await
    }

    async fn lock_elsewhere(
        &self,
        txn: &Txn,
        group: u64,
        lock: (&[u8], LockMode),
        row: Option<(View, &[u8], Option<LockMode>)>,
    ) -> Result<Option<Option<Vec<u8>>>, Error> {
        // Who had the lock may have changed the catalog, and its commit may be shown there and not
        // here yet: it is before the next view of this group is taken, however wrong the clocks are.
        let at = txn.at(group).await?;
        let (defined, read) = at.lock_newest(lock, row).await?;
        // It never is if this node leads the catalog's group no more and has not noticed: a commit in
        // the table's group alone would not find that out.
        if txn.newest_version(&self.version_key).await? < defined {
            return Err(StoreError::Txn(TxnError::SerializationFailure).into());
        }
        Ok(read)
    }

    /// Marks a table that lies in another group as defined anew by `txn`, beside its lock there: who
    /// locks it next learns at what time, and needs a catalog as new. Goes with [`Database::bump`],
    /// which gives the catalog that time.
    pub(crate) async fn fence(&self, txn: &Txn, (id, group): (u32, u64)) -> Result<(), Error> {
        if group != self.home() {
            let key = TABLES.key(self.id, &[id_datum(id)])?;
            // The part is told of the last view, and refuses one that is too old there. A definition
            // that took none may have waited long for its lock.
            txn.view()?;
            txn.at(group).await?.write(&key, Some(&[])).await?;
        }
        Ok(())
    }

    /// Begins a transaction with its first statement, which locks a table of its anchor group
    /// first if it gives one.
    /// No [`Sight`] if that lock has to be waited for: [`Database::start`] does.
    pub fn begin_with(
        &self,
        opts: BeginOptions,
        limits: Limits,
        lock: Option<(u32, LockMode)>,
    ) -> Result<(Txn, Option<Sight>), Error> {
        let key = self.lock_key(lock)?;
        Ok(self.store.begin_with(opts, limits, self.first(&key))?)
    }

    /// Starts a statement of `txn`, locking a table of its anchor group first if it gives
    /// one, and answers what it sees.
    pub async fn start(&self, txn: &Txn, lock: Option<(u32, LockMode)>) -> Result<Sight, Error> {
        let key = self.lock_key(lock)?;
        Ok(txn.start(self.first(&key)).await?)
    }

    fn lock_key(
        &self,
        lock: Option<(u32, LockMode)>,
    ) -> Result<Option<(Vec<u8>, LockMode)>, Error> {
        let key = |(id, mode)| Ok((TABLES.key(self.id, &[id_datum(id)])?, mode));
        lock.map(key).transpose()
    }

    fn first<'a>(&'a self, lock: &'a Option<(Vec<u8>, LockMode)>) -> Start<'a> {
        Start {
            lock: lock.as_ref().map(|(key, mode)| (&key[..], *mode)),
            version_of: &self.version_key,
        }
    }

    fn cached(&self) -> Arc<Snapshot> {
        Arc::clone(&self.cached.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(crate) fn reader(&self) -> Result<Txn, Error> {
        let mut opts = BeginOptions::new(Isolation::ReadCommitted);
        opts.read_only = true;
        Ok(self.store.begin(opts, Limits::default())?)
    }

    /// The committed catalog that a statement of `txn` sees.
    async fn committed(&self, txn: &Txn, sight: Sight) -> Result<Arc<Snapshot>, Error> {
        let view = sight.view;
        let version = match sight.version {
            Some(v) => v.as_u64(),
            None => txn.version_at(view, &self.version_key).await?.as_u64(),
        };
        let cached = self.cached();
        if cached.version() == version {
            return Ok(cached);
        }
        let _one = self.loading.lock().await;
        let cached = self.cached();
        if cached.version() == version {
            return Ok(cached);
        }
        // Reads of a whole catalog are boxed: they are rare, and every statement's future would have
        // room for one.
        let new =
            Arc::new(Box::pin(Snapshot::load(txn, self, At::View(view), None, version)).await?);
        let mut slot = self.cached.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.version() < version {
            *slot = Arc::clone(&new);
        }
        Ok(new)
    }

    /// The newest catalog that was committed before this was called, or a later one.
    pub async fn last_committed(&self) -> Result<Arc<Snapshot>, Error> {
        let reader = self.reader()?;
        let view = reader.view()?;
        self.committed(&reader, view.into()).await
    }

    /// The newest committed catalog, whatever `txn`'s snapshot.
    async fn newest(&self, txn: &Txn) -> Result<Arc<Snapshot>, Error> {
        let version = txn.newest_version(&self.version_key).await?.as_u64();
        let cached = self.cached();
        // A version loaded once is committed for good.
        if cached.version() == version {
            return Ok(cached);
        }
        self.last_committed().await
    }
}

/// The search indexes of `s` that nobody has committed.
async fn own_searches(db: &Database, txn: &Txn, s: &Snapshot) -> Result<BTreeSet<u32>, Error> {
    let mut own = BTreeSet::new();
    for t in s.tables() {
        for i in &t.searches {
            let key = SEARCHES.key(db.id, &[id_datum(t.def.id), id_datum(i.id)])?;
            if txn.newest_version(&key).await?.as_u64() == 0 {
                own.insert(i.id);
            }
        }
    }
    Ok(own)
}

/// The catalog as one transaction sees it, statement by statement.
#[derive(Default)]
pub struct TxnCatalog {
    /// How many definitions the transaction ran or undid: none means it sees a shared catalog.
    changes: u64,
    /// The last private catalog and what it was made from.
    private: Option<(Basis, Arc<Snapshot>)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Basis {
    /// The newest committed version in it.
    committed: u64,
    changes: u64,
    /// The snapshot that hides later indexes, unless the transaction reads newer ones anyway.
    hides_after: Option<u64>,
}

impl TxnCatalog {
    /// Notes that the transaction ran a definition, or undid some by `ROLLBACK TO`.
    pub fn changed(&mut self) {
        self.changes += 1;
    }

    /// Whether plans made now must not be shared with other sessions.
    pub fn is_private(&self) -> bool {
        self.changes > 0
    }

    /// What [`at`](Self::at) answers, if that takes no read: nothing was defined since the last
    /// statement here.
    pub fn known(&self, db: &Database, sight: Sight, one_snapshot: bool) -> Option<Arc<Snapshot>> {
        let version = sight
            .version
            .filter(|_| !one_snapshot && self.changes == 0)?;
        Some(db.cached()).filter(|c| c.version() == version.as_u64())
    }

    /// The catalog for a statement of `txn` that sees `sight`. With `one_snapshot`, at
    /// REPEATABLE READ and SERIALIZABLE, names are looked up in the newest catalog, and an
    /// index committed after the snapshot, or made by the transaction itself, is kept up to
    /// date but not read: it may lack rows that the snapshot sees.
    pub async fn at(
        &mut self,
        db: &Database,
        txn: &Txn,
        sight: impl Into<Sight>,
        one_snapshot: bool,
    ) -> Result<Arc<Snapshot>, Error> {
        let sight = sight.into();
        if !one_snapshot && self.changes == 0 {
            return db.committed(txn, sight).await;
        }
        let view = sight.view;
        let snapshot = view.ts().as_u64();
        loop {
            let committed = if one_snapshot {
                if sight.version.is_none() {
                    // Else that waited for them: commits on their way that are in the snapshot. A
                    // catalog without them may have an index that is gone.
                    txn.version_at(view, &db.version_key).await?;
                }
                txn.newest_version(&db.version_key).await?.as_u64()
            } else {
                txn.version_at(view, &db.version_key).await?.as_u64()
            };
            let basis = Basis {
                committed,
                changes: self.changes,
                hides_after: one_snapshot.then_some(snapshot),
            };
            if let Some((b, s)) = &self.private
                && *b == basis
            {
                return Ok(Arc::clone(s));
            }
            let loaded = if self.changes == 0 {
                let newest = db.newest(txn).await?;
                if newest.version() <= snapshot {
                    return Ok(newest);
                }
                Ok(newest)
            } else if one_snapshot {
                let v = private_version();
                let s = Box::pin(Snapshot::load(txn, db, At::Latest, None, v)).await;
                s.map(Arc::new)
            } else {
                let v = private_version();
                let s = Box::pin(Snapshot::load(txn, db, At::View(view), None, v)).await?;
                // Its own search indexes are nowhere yet: they are made after the commit.
                let own = own_searches(db, txn, &s).await?;
                let s = Arc::new(match own.is_empty() {
                    true => s,
                    false => s.hiding(v, |_, i| own.contains(&i)),
                });
                self.private = Some((basis, Arc::clone(&s)));
                return Ok(s);
            };
            // The parts of a newest catalog are read one after another: only an unchanged
            // version makes them one, and an error of theirs one of the catalog.
            if txn.newest_version(&db.version_key).await?.as_u64() != committed {
                continue;
            }
            let loaded = loaded?;
            let mut shown = BTreeSet::new();
            for t in loaded.tables() {
                for i in &t.indexes {
                    let key = INDEXES.key(db.id, &[id_datum(t.def.id), id_datum(i.id)])?;
                    let made = txn.newest_version(&key).await?.as_u64();
                    if made != 0 && made <= snapshot {
                        shown.insert((t.def.id, i.id));
                    }
                }
                for i in &t.searches {
                    let key = SEARCHES.key(db.id, &[id_datum(t.def.id), id_datum(i.id)])?;
                    let made = txn.newest_version(&key).await?.as_u64();
                    if made != 0 && made <= snapshot {
                        shown.insert((t.def.id, i.id));
                    }
                }
            }
            let hidden = loaded.hiding(private_version(), |t, i| !shown.contains(&(t, i)));
            let hidden = Arc::new(hidden);
            self.private = Some((basis, Arc::clone(&hidden)));
            return Ok(hidden);
        }
    }
}
