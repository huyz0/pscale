//! `CREATE INDEX CONCURRENTLY`: the entries of an index are written while others write its table (decision
//! OQ-113). Who writes the table after the index is defined keeps it up to date, so each row that was there
//! before needs its entry once, and a reader finds rows by it when all have theirs.

mod alone;

use std::ops::Bound;
use std::time::Duration;

use pscale_sql::utility::CreateIndex;
use pscale_sql::{IndexDef, SqlState};
use pscale_store::{At, Chunk, Limits, StoreError, Txn};
use pscale_txn::{
    BeginOptions, Current, IfHeld, Insert, Isolation, LockMode, RowOp, RowOps, TxnError, View,
};
use tokio::time::Instant;

use alone::Pace;

use crate::build::Builder;
use crate::define::{Notice, error};
use crate::index::Defined;
use crate::key;
use crate::numbers::commit;
use crate::stored::At::Latest;
use crate::stored::{UNREADY, id_datum};
use crate::table::Table;
use crate::{Building, Database, Error, Snapshot};

/// How many rows one transaction gives their entries: about a millisecond, for which who changes one waits.
const TOGETHER: usize = 1024;

/// How long it lets others pass before it waits in its turn for a lock, and how long it waits in all before it
/// tries again later.
const WAITS: (Duration, Duration) = (Duration::from_millis(500), Duration::from_millis(750));

/// How long it may hold what writers wait for: with its turn above, they wait for half a second at most.
const HOLDS: Duration = Duration::from_millis(250);

/// How long the others are left alone after that: the first time, and at most.
const PAUSE: (Duration, Duration) = (Duration::from_millis(10), Duration::from_secs(1));

/// An index that is being built: its table, its number, and what the rows lie under.
#[derive(Clone, Copy)]
struct Built {
    table: u32,
    index: u32,
    heap: u32,
    /// `lock_timeout`, for each lock.
    limit: Option<Duration>,
}

/// How a batch of rows ended.
#[derive(Default)]
struct Batch {
    /// The key of the last row that was looked at, if there may be more.
    last: Option<Vec<u8>>,
    /// The keys of rows that are to be taken alone: others had them, or changed them.
    left: Vec<Vec<u8>>,
}

/// Whether what failed may do once others are done.
fn passes(e: &Error) -> bool {
    let Error::Store(e) = e else {
        return false;
    };
    let conflicts = [
        TxnError::SerializationFailure,
        TxnError::Deadlock,
        TxnError::ConcurrentDelete,
        // Its part in another group ended there with the group's leader.
        TxnError::NoSuchTxn,
    ];
    *e == StoreError::LockTimeout || conflicts.map(StoreError::Txn).contains(e)
}

/// Whether a commit was refused until there is room for what it wrote. It had its locks.
fn wants_room(e: &Error) -> bool {
    let full = [TxnError::OutOfMemory, TxnError::LogBackpressure].map(StoreError::Txn);
    matches!(e, Error::Store(e) if *e == StoreError::Behind || full.contains(e))
}

/// Does `work`, for which others wait, in time or not at all.
async fn quickly<T>(work: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    let done = tokio::time::timeout(HOLDS, work).await;
    done.unwrap_or(Err(StoreError::LockTimeout.into()))
}

/// Leaves others alone for longer each time that something failed because of them.
struct Patience {
    pause: Duration,
    since: Instant,
    limit: Option<Duration>,
}

impl Patience {
    fn new(limit: Option<Duration>) -> Self {
        Patience {
            pause: PAUSE.0,
            since: Instant::now(),
            limit,
        }
    }

    /// What is left of `lock_timeout`, if there is one.
    fn left(&self) -> Option<Duration> {
        self.limit.map(|l| l.saturating_sub(self.since.elapsed()))
    }

    /// Waits after `e`, or gives it back if trying again is of no use or `lock_timeout` is over. That is for
    /// locks: it begins anew after a wait for room.
    async fn after(&mut self, e: Error) -> Result<(), Error> {
        if wants_room(&e) {
            self.pause().await;
            self.since = Instant::now();
            return Ok(());
        }
        let left = self.left().unwrap_or(Duration::MAX);
        if !passes(&e) || left.is_zero() {
            return Err(e);
        }
        self.pause = self.pause.min(left);
        self.pause().await;
        Ok(())
    }

    async fn pause(&mut self) {
        tokio::time::sleep(self.pause).await;
        self.pause = PAUSE.1.min(self.pause * 2);
    }
}

/// How long one transaction waits for a lock if so much of `lock_timeout` is left, a third of it in its turn.
fn limits(left: Option<Duration>) -> Limits {
    let lock = left.map_or(WAITS.1, |l| l.clamp(Duration::from_millis(1), WAITS.1));
    Limits {
        deadlock: WAITS.0.min(lock * 2 / 3),
        lock: Some(lock),
        session: None,
        prompt: true,
    }
}

impl Database {
    /// `CREATE INDEX CONCURRENTLY` in transactions of its own, or none if that is for [`Database::create_index`]
    /// to do. No writer waits for it for longer than a moment. `limit` is `lock_timeout`. If it fails after the
    /// index is defined, or is dropped, the index stays unready.
    pub async fn create_index_online(
        &self,
        c: &CreateIndex,
        path: &[String],
        (by, limit): (Building<'_>, Option<Duration>),
    ) -> Result<Option<Option<Notice>>, Error> {
        if c.using.is_some() {
            return Ok(None);
        }
        let mut patience = Patience::new(limit);
        let defined = loop {
            match self.define_online(c, path, (by, patience.left())).await {
                Ok(defined) => break defined,
                Err(e) => patience.after(e).await?,
            }
        };
        let Some((made, heap)) = defined else {
            return Ok(None);
        };
        let built = match made {
            Defined::Index(table, index) => Built {
                table,
                index,
                heap,
                limit,
            },
            Defined::Done(notice) => return Ok(Some(notice)),
        };
        self.fill(built, by).await?;
        let mut patience = Patience::new(limit);
        while let Err(e) = self.finish(built, patience.left()).await {
            patience.after(e).await?;
        }
        Ok(Some(None))
    }

    /// Defines the index, and says what the rows lie under.
    async fn define_online(
        &self,
        c: &CreateIndex,
        path: &[String],
        (by, left): (Building<'_>, Option<Duration>),
    ) -> Result<Option<(Defined, u32)>, Error> {
        let txn = self.begin_online(left)?;
        let Some(found) = self.find(&txn, &c.table, path).await? else {
            return Ok(None);
        };
        if !found.has_rows() {
            return Ok(None);
        }
        self.lock_aside(&txn, (found.id, found.group)).await?;
        let made = quickly(async {
            // Another may have its name by now.
            let now = self.find(&txn, &c.table, path).await?;
            if !now.is_some_and(|n| (n.id, n.group) == (found.id, found.group)) {
                return Err(StoreError::Txn(TxnError::SerializationFailure).into());
            }
            let table = self.table(&txn, found.id).await?;
            if table.is_divided() || !table.copies.is_empty() {
                return Ok(None);
            }
            let made = self.define_index(&txn, c, path, by, false).await?;
            Ok(Some((made, table.rows.stored_under()?)))
        });
        let made = made.await?;
        if made.is_some() {
            commit(&txn).await?;
        }
        Ok(made)
    }

    fn begin_online(&self, left: Option<Duration>) -> Result<Txn, Error> {
        let opts = BeginOptions {
            spread: self.is_spread().then(|| self.id()),
            ..BeginOptions::new(Isolation::ReadCommitted)
        };
        Ok(self.store().begin(opts, limits(left))?)
    }

    /// Takes the lock of a table that keeps writers out, once none is open.
    async fn lock_aside(&self, txn: &Txn, (id, group): (u32, u64)) -> Result<(), Error> {
        let key = self.lock_key_of(id);
        let at = txn.at(group).await?;
        Ok(at.lock_object_aside(&key, LockMode::NoKeyUpdate).await?)
    }

    /// The table as it is now, locked as by who writes it, if the index still lacks entries and the rows are
    /// those that it was defined on.
    async fn unready(&self, txn: &Txn, built: Built) -> Result<Table, Error> {
        let group = self.group_of(txn, built.table).await?;
        self.lock_table(txn, (built.table, group), LockMode::Share)
            .await?;
        let one = Snapshot::load(txn, self, Latest, Some(built.table), 0).await?;
        let table = one.into_table(built.table);
        let is_same = |t: &Table| {
            let rows = t.rows.stored_under().ok();
            t.group == group && t.unready.contains(&built.index) && rows == Some(built.heap)
        };
        table.filter(is_same).ok_or_else(|| {
            let e = "index was changed or dropped while it was built";
            error(SqlState::OBJECT_NOT_IN_PREREQUISITE_STATE, e.into())
        })
    }

    /// Gives every row its entry.
    async fn fill(&self, built: Built, by: Building<'_>) -> Result<(), Error> {
        let mut after: Option<Vec<u8>> = None;
        let mut left: Vec<Vec<u8>> = Vec::new();
        let mut pace = Pace::new();
        loop {
            let mut patience = Patience::new(built.limit);
            while let Err(e) = self.let_merge(built, &mut pace).await {
                patience.after(e).await?;
            }
            let mut patience = Patience::new(built.limit);
            let batch = loop {
                let how = (by, patience.left(), &mut pace);
                match self.fill_alone(built, after.as_deref(), how).await {
                    Ok(None) => {}
                    Ok(Some(batch)) => break batch,
                    Err(e) => {
                        pace.small();
                        patience.after(e).await?;
                        continue;
                    }
                }
                match self
                    .fill_some(built, after.as_deref(), patience.left())
                    .await
                {
                    Ok(batch) => {
                        pace.done(TOGETHER);
                        break batch;
                    }
                    Err(e) => patience.after(e).await?,
                }
            };
            left.extend(batch.left);
            after = batch.last;
            if left.len() >= TOGETHER || after.is_none() {
                for row in left.drain(..) {
                    let mut patience = Patience::new(built.limit);
                    while let Err(e) = self.fill_one(built, &row, (by, patience.left())).await {
                        patience.after(e).await?;
                    }
                }
            }
            if after.is_none() {
                return Ok(());
            }
            // Where commits wait for nothing, nothing else gives this thread back.
            tokio::task::yield_now().await;
        }
    }

    /// Gives rows behind the key `after` their entries, as far as nobody has to be waited for.
    async fn fill_some(
        &self,
        built: Built,
        after: Option<&[u8]>,
        left: Option<Duration>,
    ) -> Result<Batch, Error> {
        let txn = self.begin_online(left)?;
        let table = self.unready(&txn, built).await?;
        let index = index_of(&table, built)?;
        let mut prefix = Vec::with_capacity(key::PREFIX);
        let heap = table.rows.stored_under()?;
        key::begin(&mut prefix, self.id(), table.def.id, heap);
        let (start, end) = key::all(&prefix);
        let start = match after {
            Some(k) => Bound::Excluded(k),
            None => start.as_ref().map(|k| &**k),
        };
        let at = txn.at(table.group).await?;
        let view = txn.view()?;
        let mut chunk = Chunk::new();
        chunk.expect(TOGETHER);
        at.scan(view, start, end.as_ref().map(|k| &**k), &mut chunk)
            .await?;
        if chunk.is_empty() {
            return Ok(Batch::default());
        }
        let mut builder = Builder::new(self.id(), &table, index)?;
        let filled = quickly(fill_chunk(&at, view, &chunk, &mut builder)).await;
        let last = chunk.more().then(|| chunk.row(chunk.len() - 1).0.to_vec());
        let left = match filled {
            Ok(left) => {
                commit(&txn).await?;
                left
            }
            // One that waits, for a commit or a disk, must not make others wait for the rest.
            Err(Error::Store(StoreError::LockTimeout)) => {
                (0..chunk.len()).map(|i| chunk.row(i).0.to_vec()).collect()
            }
            Err(e) => return Err(e),
        };
        Ok(Batch { last, left })
    }

    /// Gives the row that was under `row` its entry, once nobody else has it.
    async fn fill_one(
        &self,
        built: Built,
        row: &[u8],
        (by, left): (Building<'_>, Option<Duration>),
    ) -> Result<(), Error> {
        let txn = self.begin_online(left)?;
        let table = self.unready(&txn, built).await?;
        let index = index_of(&table, built)?;
        let at = txn.at(table.group).await?;
        let now = match at.lock_current(txn.view()?, row, LockMode::Share).await? {
            Current::Same => row,
            // Who gave it another key has written its entry, which is there or is the same.
            Current::Changed(now) => &now.into_vec(),
            Current::Deleted | Current::SelfModified | Current::Held => return Ok(()),
        };
        let filled = quickly(async {
            let stored = at.read_latest(now, |v| v.map(<[u8]>::to_vec)).await?;
            let Some(stored) = stored else {
                return Ok(());
            };
            let mut builder = Builder::new(self.id(), &table, index)?;
            let (mut entry, mut value) = (Vec::new(), Vec::new());
            if !builder.entry((now, &stored), (&mut entry, &mut value))? {
                at.write(&entry, Some(&value)).await?;
            } else if at.insert_unique(&entry, &value).await? == Insert::Exists
                && !has(&at, RowOp::Insert(&entry, &value)).await?
            {
                return Err(builder.duplicate(&stored, by.style)?);
            }
            Ok(())
        });
        filled.await?;
        commit(&txn).await
    }

    /// Lets readers use the index. Its row is written anew, so that who has an older snapshot, some of whose
    /// rows have no entry, sees that it is later than that.
    async fn finish(&self, built: Built, left: Option<Duration>) -> Result<(), Error> {
        let txn = self.begin_online(left)?;
        let group = self.group_of(&txn, built.table).await?;
        self.lock_aside(&txn, (built.table, group)).await?;
        let written = quickly(async {
            let table = self.unready(&txn, built).await?;
            let index = index_of(&table, built)?;
            let row = [id_datum(built.table), id_datum(built.index)];
            txn.write(&UNREADY.key(self.id(), &row)?, None)?;
            self.put_index(&txn, built.table, index, false)?;
            self.fence(&txn, (built.table, table.group)).await?;
            self.bump(&txn).await
        });
        written.await?;
        commit(&txn).await
    }
}

fn index_of(table: &Table, built: Built) -> Result<&IndexDef, Error> {
    let index = table.indexes.iter().find(|i| i.id == built.index);
    index.ok_or_else(crate::stored::corrupt)
}

/// Locks the rows of `chunk`, seen by `view`, and gives them their entries. Returns the keys of those that it
/// left alone.
async fn fill_chunk(
    at: &At<'_>,
    view: View,
    chunk: &Chunk,
    builder: &mut Builder<'_>,
) -> Result<Vec<Vec<u8>>, Error> {
    let mut left = Vec::new();
    let mut locks = RowOps::default();
    for i in 0..chunk.len() {
        locks.push(RowOp::Lock(chunk.row(i).0, LockMode::Share));
    }
    let held = (IfHeld::Skip, usize::MAX);
    let found = at.lock_rows(view, &locks, held).await?;
    let mut ops = RowOps::default();
    let mut whose = Vec::with_capacity(chunk.len());
    let (mut entry, mut value) = (Vec::new(), Vec::new());
    for (i, now) in found.iter().enumerate() {
        let (own, stored) = chunk.row(i);
        match now {
            Current::Same => {
                let alone = builder.entry((own, stored), (&mut entry, &mut value))?;
                ops.push(match alone {
                    true => RowOp::Insert(&entry, &value),
                    false => RowOp::Put(&entry, &value),
                });
                whose.push(i);
            }
            Current::Deleted | Current::SelfModified => {}
            Current::Changed(_) | Current::Held => left.push(own.to_vec()),
        }
    }
    let mut from = 0;
    while from < ops.len() {
        let (done, r) = at.run_rows(view, &ops, from).await;
        r?;
        if done < ops.len() && !has(at, ops.get(done)).await? {
            left.push(chunk.row(whose[done]).0.to_vec());
        }
        from = done + 1;
    }
    Ok(left)
}

/// Whether the entry that `op` would insert is there already: who inserted its row has written it.
async fn has(at: &At<'_>, op: RowOp<'_>) -> Result<bool, Error> {
    let RowOp::Insert(entry, value) = op else {
        return Ok(false);
    };
    Ok(at.read_latest(entry, |v| v == Some(value)).await?)
}
