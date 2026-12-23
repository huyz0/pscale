//! One database's catalog: its cached version, its ids, and the catalog a statement plans with.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use pscale_exec::types::Datum;
use pscale_exec::{ExecError, SqlState};
use pscale_sql::Catalog;
use pscale_store::{Limits, Sight, Start, Store, Txn};
use pscale_txn::{BeginOptions, Isolation, LockMode};

use crate::Error;
use crate::snapshot::Snapshot;
use crate::stored::{At, Cursor, FIRST_ID, FORMAT, INDEXES, TABLES, VERSION, id_datum};

/// A database of one group. One value per database and term of the group: it hands out the ids.
pub struct Database {
    id: u64,
    store: Store,
    /// The next table or index id. An id that a rolled back transaction took is not returned.
    next_id: AtomicU32,
    /// The newest version loaded.
    cached: Mutex<Arc<Snapshot>>,
    /// Held while a version is read, so that sessions which meet a new one share its copy.
    loading: tokio::sync::Mutex<()>,
    version_key: Vec<u8>,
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

impl Database {
    /// Opens database `id`, reading its catalog.
    pub async fn open(store: Store, id: u64) -> Result<Self, Error> {
        let db = Database {
            id,
            store,
            next_id: AtomicU32::new(FIRST_ID),
            cached: Mutex::default(),
            loading: tokio::sync::Mutex::default(),
            version_key: VERSION.key(id, &[Datum::Int4(1)])?,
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
        for row in INDEXES.all(&txn, id, At::Latest, None).await?.iter() {
            let mut c = Cursor::new(row);
            c.id()?;
            last = last.max(c.id()?);
        }
        let next = last.checked_add(1).ok_or_else(no_more_ids)?;
        db.next_id.store(next, Ordering::Relaxed);
        Ok(db)
    }

    /// Its id, with which all its keys begin.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The store it is in.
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
    /// `NoKeyUpdate` to add an index, `Update` to drop it.
    pub async fn lock_table(&self, txn: &Txn, id: u32, mode: LockMode) -> Result<(), Error> {
        let key = TABLES.key(self.id, &[id_datum(id)])?;
        Ok(txn.lock_object(&key, mode).await?)
    }

    /// Begins a transaction with its first statement, which locks a table first if it gives one.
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

    /// Starts a statement of `txn`, locking a table first if it gives one, and answers what it
    /// sees.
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

    fn reader(&self) -> Result<Txn, Error> {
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
        let new = Arc::new(Snapshot::load(txn, self.id, At::View(view), None, version).await?);
        let mut slot = self.cached.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.version() < version {
            *slot = Arc::clone(&new);
        }
        Ok(new)
    }

    /// The newest committed catalog, whatever `txn`'s snapshot.
    async fn newest(&self, txn: &Txn) -> Result<Arc<Snapshot>, Error> {
        let version = txn.newest_version(&self.version_key).await?.as_u64();
        let cached = self.cached();
        // A version loaded once is committed for good.
        if cached.version() == version {
            return Ok(cached);
        }
        let reader = self.reader()?;
        let view = reader.view()?;
        self.committed(&reader, view.into()).await
    }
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
                let s = Snapshot::load(txn, db.id, At::Latest, None, v).await;
                s.map(Arc::new)
            } else {
                let v = private_version();
                let s = Arc::new(Snapshot::load(txn, db.id, At::View(view), None, v).await?);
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
            }
            let hidden = loaded.hiding(private_version(), |t, i| !shown.contains(&(t, i)));
            let hidden = Arc::new(hidden);
            self.private = Some((basis, Arc::clone(&hidden)));
            return Ok(hidden);
        }
    }
}
