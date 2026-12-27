//! One database's catalog: its cached version, its ids, and the catalog a statement plans with.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use pscale_exec::types::Datum;
use pscale_exec::{ExecError, SqlState};
use pscale_sql::Catalog;
use pscale_store::{Limits, Sight, Start, Store, StoreError, Txn};
use pscale_txn::{BeginOptions, Isolation, LockMode, SPREAD, TxnError, View};

use crate::Error;
use crate::ids::{Ids, STORED};
use crate::moved::read_moved;
use crate::numbers::Numbers;
use crate::shared::Shared;
use crate::snapshot::Snapshot;
use crate::stored::{
    At, CHECKS, Cursor, FIRST_ID, FOREIGN, FORMAT, FORMAT_DIVIDED, FORMAT_MOVED, HEAPS, INDEXES,
    MOVED, SCHEMAS, SEARCHES, SEQUENCES, STATES, TABLES, VERSION, VIEWS, id_datum,
};

/// The groups that the tables of a database that is spread may lie in.
#[derive(Clone, Debug, Default)]
pub struct Groups {
    /// Their numbers, the anchor's too.
    pub all: Vec<u64>,
    /// Where tables go that name none.
    pub unnamed: Unnamed,
}

/// Where the tables of a spread database go whose definitions do not say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Unnamed {
    /// To the database's anchor.
    #[default]
    Home,
    /// To all groups in turn, by their ids.
    InTurn,
    /// To every group, a copy to each.
    Everywhere,
}

/// A database of one group, its anchor; if it is spread, tables can lie in others. One value per database and term of the group: it hands out the ids.
pub struct Database {
    id: u64,
    store: Store,
    pub(crate) groups: Groups,
    /// What it gives its tables and so on.
    ids: Ids,
    /// What is stored under a number that is not its id.
    stored: Ids,
    /// The newest version loaded.
    cached: Mutex<Arc<Snapshot>>,
    /// Held while a version is read, so that sessions which meet a new one share its copy.
    loading: tokio::sync::Mutex<()>,
    pub(crate) version_key: Vec<u8>,
    /// How far its sequences are.
    pub(crate) numbers: Numbers,
    /// The definitions that it has in common with others.
    shared: Shared,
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

pub(crate) fn private_version() -> u64 {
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
        let mut db = Database {
            id,
            store,
            groups,
            ids: Ids::after(FIRST_ID - 1),
            stored: Ids::stored_after(0),
            cached: Mutex::default(),
            loading: tokio::sync::Mutex::default(),
            version_key: VERSION.key(id, &[Datum::Int4(1)])?,
            numbers: Numbers::default(),
            shared: Shared::default(),
        };
        let txn = db.reader()?;
        if let Some(row) = VERSION.latest(&txn, id, &[Datum::Int4(1)]).await? {
            let mut c = Cursor::new(row);
            c.int()?;
            let format = c.int()?;
            if !matches!(format, FORMAT | FORMAT_DIVIDED | FORMAT_MOVED) {
                let message = format!("catalog format {format} is not supported");
                return Err(ExecError::new(SqlState::DataCorrupted, message).into());
            }
        }
        // Not the newest that is committed: a client that is gone may have left a commit on its way to the
        // log, whose ids are taken. Who reads at a view waits for it.
        let at = At::View(txn.look().await?);
        let (mut last, mut last_stored) = (FIRST_ID - 1, 0);
        let mut taken = |n: u32| match n < STORED {
            true => last = last.max(n),
            false => last_stored = last_stored.max(n),
        };
        for row in TABLES.all(&txn, id, at, None).await?.iter() {
            let mut c = Cursor::new(row);
            taken(c.id()?);
            if !c.flag()? {
                c.text()?;
                c.text()?;
                c.int()?;
                taken(c.id_or_null()?.unwrap_or(0));
            }
        }
        for kind in [INDEXES, SEARCHES, CHECKS, SEQUENCES, HEAPS, FOREIGN] {
            for row in kind.all(&txn, id, at, None).await?.iter() {
                let mut c = Cursor::new(row);
                c.id()?;
                taken(c.id()?);
            }
        }
        for row in SCHEMAS.all(&txn, id, at, None).await?.iter() {
            let mut c = Cursor::new(row);
            c.text()?;
            taken(c.id()?);
        }
        for kind in [STATES, VIEWS] {
            for row in kind.all(&txn, id, at, None).await?.iter() {
                taken(Cursor::new(row).id()?);
            }
        }
        for row in MOVED.all(&txn, id, at, None).await?.iter() {
            taken(read_moved(row)?[2]);
        }
        db.ids = Ids::after(last);
        db.stored = Ids::stored_after(last_stored);
        Ok(db)
    }

    /// The same, which keeps those definitions only once that it has in common with others `with` this. Before its
    /// first use.
    #[must_use]
    pub fn sharing(mut self, with: &Shared) -> Self {
        self.shared = with.clone();
        self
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

    /// All that the server has.
    pub(crate) fn groups(&self) -> &[u64] {
        &self.groups.all
    }

    /// The group of table `id` if the catalog kept here has the table: what is told without
    /// reading. No other table gets its id; one that never had a row may since have gone to another group as it was
    /// attached, which who locks it learns from the catalog then.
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

    /// An id for something new that `txn` defines. If `txn` is rolled back others may get it.
    pub(crate) fn take_id(&self, txn: &Txn) -> Result<u32, Error> {
        self.take_of(&self.ids, txn)
    }

    /// The same for a number under which something is stored that has an id already.
    pub(crate) fn take_number(&self, txn: &Txn) -> Result<u32, Error> {
        self.take_of(&self.stored, txn)
    }

    fn take_of(&self, all: &Ids, txn: &Txn) -> Result<u32, Error> {
        if self.is_spread() {
            // Another group may have rows under it for a while after the rollback.
            return all.take().ok_or_else(no_more_ids);
        }
        let (id, first) = all.take_for(txn.id()).ok_or_else(no_more_ids)?;
        if let Some(taken) = first {
            txn.keep(taken);
        }
        Ok(id)
    }

    /// `id`, which `txn` took last, is that of nothing: what it was for is there already.
    pub(crate) fn give_back(&self, txn: &Txn, id: u32) {
        self.ids.give_back(id, txn.id());
    }

    /// Marks the catalog changed by `txn`: the commit makes a new version.
    pub(crate) async fn bump(&self, txn: &Txn) -> Result<(), Error> {
        let mut format = self.format(txn).await?;
        if format != FORMAT_MOVED {
            // Whoever raises it waits for this transaction, or has done so by the time that this has the lock.
            txn.lock_object(&self.format_key()?, LockMode::Share)
                .await?;
            format = self.format(txn).await?;
        }
        VERSION.put(txn, self.id, &[Datum::Int4(1), Datum::Int4(format)])
    }

    /// The format of the newest catalog and of this transaction.
    async fn format(&self, txn: &Txn) -> Result<i32, Error> {
        let row = VERSION.latest(txn, self.id, &[Datum::Int4(1)]).await?;
        row.map_or(Ok(FORMAT), |row| {
            let mut c = Cursor::new(row);
            c.int()?;
            c.int()
        })
    }

    /// What is locked to raise the format, and by those who write it as it is.
    fn format_key(&self) -> Result<Vec<u8>, Error> {
        VERSION.key(self.id, &[Datum::Int4(2)])
    }

    /// The database is one of format `to`, or a later one, from now on, for good.
    pub(crate) async fn raise_format(&self, txn: &Txn, to: i32) -> Result<(), Error> {
        if self.format(txn).await? >= to {
            return Ok(());
        }
        txn.lock_object(&self.format_key()?, LockMode::Update)
            .await?;
        // Another may have raised it further meanwhile.
        let to = to.max(self.format(txn).await?);
        VERSION.put(txn, self.id, &[Datum::Int4(1), Datum::Int4(to)])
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

    /// [`Database::lock_table`] of partition `id` for a statement that has its catalog already: false if the
    /// table was defined anew after that, `version`.
    pub async fn lock_part(
        &self,
        txn: &Txn,
        (id, group): (u32, u64),
        mode: LockMode,
        version: u64,
    ) -> Result<bool, Error> {
        let key = TABLES.key(self.id, &[id_datum(id)])?;
        let at = txn.at(group).await?;
        let (defined, _) = at.lock_newest((&key, mode), None).await?;
        Ok(defined.as_u64() <= version)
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

    /// Marks a table that lies in another group, or is a partition, as defined anew by `txn`, beside its
    /// lock there: who locks it next learns at what time, and needs a catalog as new. Goes with
    /// [`Database::bump`], which gives the catalog that time.
    pub(crate) async fn fence(&self, txn: &Txn, (id, group): (u32, u64)) -> Result<(), Error> {
        let key = TABLES.key(self.id, &[id_datum(id)])?;
        if group == self.home() {
            // Others lock it first and look at the catalog then.
            if self.part(txn, id).await?.is_some() {
                let row = txn.read_latest(&key, |v| v.map(<[u8]>::to_vec)).await?;
                row.map_or(Ok(()), |row| txn.write(&key, Some(&row)))?;
            }
        } else {
            // The part is told of the last view, and refuses one that is too old there. A definition
            // that took none may have waited long for its lock.
            txn.look().await?;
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

    /// The key that is locked for table `id`; nothing for a number that no table can have.
    pub fn lock_key_of(&self, id: u32) -> Vec<u8> {
        TABLES.key(self.id, &[id_datum(id)]).unwrap_or_default()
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

    /// The catalog that was read last, which may not be the newest: what is told without reading.
    pub fn cached(&self) -> Arc<Snapshot> {
        Arc::clone(&self.cached.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(crate) fn reader(&self) -> Result<Txn, Error> {
        let mut opts = BeginOptions::new(Isolation::ReadCommitted);
        opts.read_only = true;
        Ok(self.store.begin(opts, Limits::default())?)
    }

    /// The committed catalog that a statement of `txn` sees.
    pub(crate) async fn committed(&self, txn: &Txn, sight: Sight) -> Result<Arc<Snapshot>, Error> {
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
        let new = Box::pin(Snapshot::load(txn, self, At::View(view), None, version)).await?;
        let new = Arc::new(self.shared.share(new));
        let mut slot = self.cached.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.version() < version {
            *slot = Arc::clone(&new);
        }
        Ok(new)
    }

    /// The newest catalog that was committed before this was called, or a later one.
    pub async fn last_committed(&self) -> Result<Arc<Snapshot>, Error> {
        let reader = self.reader()?;
        let view = reader.look().await?;
        self.committed(&reader, view.into()).await
    }

    /// The newest committed catalog, whatever `txn`'s snapshot.
    pub(crate) async fn newest(&self, txn: &Txn) -> Result<Arc<Snapshot>, Error> {
        let version = txn.newest_version(&self.version_key).await?.as_u64();
        let cached = self.cached();
        // A version loaded once is committed for good.
        if cached.version() == version {
            return Ok(cached);
        }
        self.last_committed().await
    }
}
