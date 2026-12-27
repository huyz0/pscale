//! The search indexes of a node's databases (decision OQ-82).
//!
//! The service that keeps them goes by what each bucket's manifest says, and [`Definitions`] reads that
//! for it. This module tells it what a manifest is to say: the search indexes in a database's committed
//! catalog, once for each version and term.

pub(crate) mod about;
mod latest;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use pscale_catalog::{Database, Snapshot};
use pscale_exec::{ExecError, SqlState};
use pscale_search::service::Stop;
use pscale_search::{Handover, IndexError, Refused, Service, Status, Tasks};
use pscale_sql::Catalog;
use pscale_sql::search::SearchIndex;
use pscale_store::{Ended, KeyRange, StoreError, Txn};
use tokio::runtime::Handle;
use tokio::sync::{Semaphore, oneshot, watch};
use tokio::task::block_in_place;
use tokio::time::{Instant, timeout_at};

use crate::host::exec_error;

pub use about::Definitions;
use latest::Latest;

/// The first wait after a catalog could not be read, and the longest, doubling in between.
const RETRY: Duration = Duration::from_millis(10);
const RETRY_MAX: Duration = Duration::from_secs(1);

/// What keeps the search indexes of the databases of a gateway.
#[derive(Clone)]
pub struct Searches {
    /// The same that the store's files are given.
    pub service: Service,
    tasks: Arc<dyn Tasks>,
    /// Who opens an index holds a thread, also while it waits for files: of all databases only so many do.
    opens: Arc<Semaphore>,
}

impl Searches {
    /// `tasks` runs what has to go on when a client is gone, on a runtime with several threads. At most `opens`
    /// indexes are opened at once.
    pub fn new(service: Service, tasks: Arc<dyn Tasks>, opens: usize) -> Self {
        let opens = Arc::new(Semaphore::new(opens.max(1)));
        Searches {
            service,
            tasks,
            opens,
        }
    }
}

/// The search indexes of a database in one term of its group.
pub(crate) struct Keeper {
    searches: Searches,
    data: Arc<Database>,
    /// Where the rows of its tables are.
    bucket: u64,
    term: u64,
    /// The last version of the catalog that was handed over.
    handed: AtomicU64,
    follows: Latest,
    opening: Opening,
}

impl Keeper {
    /// None for a database that stays in memory: its indexes would have no files.
    pub(crate) fn new(searches: &Searches, data: &Arc<Database>, term: u64) -> Option<Arc<Keeper>> {
        let bucket = data.store().bucket_of(data.id())?;
        Some(Arc::new(Keeper {
            searches: searches.clone(),
            data: Arc::clone(data),
            bucket,
            term,
            handed: AtomicU64::new(0),
            follows: Latest::default(),
            opening: Opening::default(),
        }))
    }

    /// Hands over what `catalog` says of search indexes, unless that or a later version was. For one
    /// that was handed over this is a look in memory.
    #[inline]
    pub(crate) fn hand_over(&self, catalog: &Snapshot) {
        if catalog.version() > self.handed.load(Relaxed) && !catalog.is_private() {
            self.hand(catalog);
        }
    }

    #[cold]
    fn hand(&self, catalog: &Snapshot) {
        let mut indexes = BTreeMap::new();
        for table in catalog.tables() {
            let of = |i: &SearchIndex| {
                Some((u64::from(i.stored_under()), about::write(&table.rows, i)?))
            };
            indexes.extend(table.searches.iter().filter_map(of));
        }
        let handover = Handover {
            term: self.term,
            version: catalog.version(),
            indexes,
        };
        let service = &self.searches.service;
        service.hand_over(self.bucket, self.data.id(), handover);
        self.handed.fetch_max(catalog.version(), Relaxed);
    }

    /// Commits `txn`, which changed the catalog, and hands the new one over, whether or not
    /// somebody still waits for the answer.
    pub(crate) async fn commit(self: &Arc<Self>, txn: Arc<Txn>) -> Result<Ended, StoreError> {
        let (tell, told) = oneshot::channel();
        let keeper = Arc::clone(self);
        self.searches.tasks.run(Box::pin(async move {
            let ended = txn.commit().await;
            drop(txn);
            // After an error nobody knows, so the catalog is asked.
            let may_have = !matches!(ended, Ok(e) if e != Ended::Committed);
            let _ = tell.send(ended);
            if may_have {
                keeper.follow().await;
            }
        }));
        told.await.unwrap_or(Err(StoreError::Stopped))
    }

    /// Hands over the catalog that is committed now, however long it takes to read, unless the term
    /// ends: whoever leads then finds out by itself. One task does so for all commits meanwhile.
    async fn follow(&self) {
        let (mut worker, mut wait) = (self.follows.ask(), RETRY);
        while let Some(at_work) = worker.take_if(|_| !self.data.store().is_over()) {
            worker = if let Ok(catalog) = self.data.last_committed().await {
                self.hand_over(&catalog);
                at_work.done()
            } else {
                tokio::time::sleep(wait).await;
                wait = (2 * wait).min(RETRY_MAX);
                Some(at_work)
            };
        }
    }

    /// The search index `index` over the rows with the keys `rows`, open, with all that is committed
    /// now ([`Service::reader`]). [`IndexError::Busy`] after `wait`, but then it goes on: it is opened by a task that no
    /// statement ends, and keeps the commits that it took.
    pub(crate) async fn reader(
        self: &Arc<Self>,
        rows: &KeyRange,
        index: u64,
        (stop, wait): (Stop<'_>, Duration),
    ) -> Result<Arc<pscale_search::SearchIndex>, IndexError> {
        let until = Instant::now() + wait;
        let (service, key) = (&self.searches.service, (self.data.id(), index));
        let open = async {
            let begun = match service.is_live(self.bucket, key) {
                Some(false) => Some(self.open(rows, index)),
                _ => self.opening.under_way(index),
            };
            if let Some(mut begun) = begun {
                // An error is the closed channel, which is what is waited for.
                let _ = begun.changed().await;
                if service.is_live(self.bucket, key) == Some(false) {
                    // What the task could not do is not tried again at once.
                    return Err(Refused::Behind.into());
                }
            }
            let stop = || stop() || Instant::now() >= until;
            let at = (self.bucket, &rows.start[..]);
            service.reader(self.data.store(), at, key, &stop).await
        };
        let open = timeout_at(until, open).await;
        open.unwrap_or(Err(IndexError::Busy))
    }

    /// Has a task open `index`, unless one does.
    fn open(self: &Arc<Self>, rows: &KeyRange, index: u64) -> watch::Receiver<()> {
        let (begun, done) = self.opening.begin(index);
        let Some(done) = done else {
            return begun;
        };
        let keeper = Arc::clone(self);
        let start = rows.start.clone();
        self.searches.tasks.run(Box::pin(async move {
            let (service, key) = (&keeper.searches.service, (keeper.data.id(), index));
            let (store, at) = (keeper.data.store(), (keeper.bucket, &start[..]));
            let _turn = keeper.searches.opens.acquire().await;
            // It takes a core for seconds, which the threads that all share are not to wait for.
            let _ = block_in_place(|| {
                let stop = || store.is_over();
                Handle::current().block_on(service.reader(store, at, key, &stop))
            });
            drop(done);
        }));
        begun
    }

    async fn status(&self, table: (u32, u32), index: u32) -> Result<Status, IndexError> {
        let id = self.data.id();
        let at = about::rows_of(id, table).start;
        let key = (id, u64::from(index));
        let service = &self.searches.service;
        service
            .status(self.data.store(), (self.bucket, &at), key)
            .await
    }

    /// The bytes that its files take; none if they cannot be asked.
    pub(crate) async fn size(&self, table: (u32, u32), index: u32) -> Option<u64> {
        let id = self.data.id();
        let at = about::rows_of(id, table).start;
        let key = (id, u64::from(index));
        let service = &self.searches.service;
        let size = service.size(self.data.store(), (self.bucket, &at), key);
        size.await.ok()
    }
}

/// The indexes that tasks open: each channel closes when that has ended, also by a panic.
#[derive(Default)]
struct Opening(Mutex<BTreeMap<u64, watch::Receiver<()>>>);

impl Opening {
    /// What tells when `index` is open, if a task is about to open it.
    fn under_way(&self, index: u64) -> Option<watch::Receiver<()>> {
        let begun = lock(&self.0).get(&index).cloned();
        begun.filter(|b| b.has_changed().is_ok())
    }

    /// What tells when `index` is open, and what to drop then for whoever is to open it: nobody else does.
    fn begin(&self, index: u64) -> (watch::Receiver<()>, Option<watch::Sender<()>>) {
        let mut under_way = lock(&self.0);
        under_way.retain(|_, begun| begun.has_changed().is_ok());
        if let Some(begun) = under_way.get(&index) {
            return (begun.clone(), None);
        }
        let (done, begun) = watch::channel(());
        under_way.insert(index, begun.clone());
        (begun, Some(done))
    }
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

fn catalog_error(e: pscale_catalog::Error) -> ExecError {
    match e {
        pscale_catalog::Error::Store(e) => {
            ExecError::new(SqlState::Source(e.sqlstate()), e.to_string())
        }
        pscale_catalog::Error::Sql(e) => exec_error(e),
        pscale_catalog::Error::Violation(_) => ExecError::new(
            SqlState::InternalError,
            "a catalog that breaks a constraint",
        ),
    }
}

/// How far the index `name` is, looked for in the schemas of `path` if its schema is not named, in the
/// newest committed catalog.
pub(crate) async fn status(
    data: &Database,
    keeper: Option<&Keeper>,
    name: &[String],
    path: &[String],
) -> Result<&'static str, ExecError> {
    let error = |code, message| ExecError::new(SqlState::Source(code), message);
    let (schemas, name) = match name {
        [name] => (path, name),
        [schema, name] => (std::slice::from_ref(schema), name),
        _ => {
            let e = format!(
                "improper relation name (too many dotted names): {}",
                name.join(".")
            );
            return Err(error("42601", e));
        }
    };
    let catalog = data.last_committed().await.map_err(catalog_error)?;
    if let Some(keeper) = keeper {
        keeper.hand_over(&catalog);
    }
    for schema in schemas {
        for table in catalog.tables().filter(|t| t.def.schema == *schema) {
            if let Some(index) = table.searches.iter().find(|i| i.name == *name) {
                let Some(keeper) = keeper else {
                    return Ok("unavailable");
                };
                let status = keeper
                    .status((table.def.id, table.rows.heap), index.stored_under())
                    .await;
                let status = status.map_err(|e| error("58030", e.to_string()))?;
                return Ok(match status {
                    Status::Ready => "ready",
                    Status::Behind => "behind",
                    Status::Building => "building",
                    Status::Full => "full",
                    Status::Failed => "failed",
                });
            }
            let ordered = table.indexes.iter().any(|i| i.name == *name);
            // These get their entries with the rows.
            if ordered || table.primary_key_name.as_ref() == Some(name) {
                return Ok("ready");
            }
            if table.def.name == *name {
                return Err(error("42809", format!("\"{name}\" is not an index")));
            }
        }
    }
    let e = format!("relation \"{name}\" does not exist");
    Err(error("42P01", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An index that nobody used for a while is closed, and opened again by the next who asks.
    #[test]
    fn an_index_is_opened_by_one_at_a_time_and_again_later() {
        let opening = Opening::default();
        let (begun, done) = opening.begin(1);
        let (also, none) = opening.begin(1);
        assert!(done.is_some() && none.is_none());
        assert!(opening.begin(2).1.is_some());
        assert!(begun.has_changed().is_ok() && opening.under_way(1).is_some());
        drop(done);
        assert!(opening.under_way(1).is_none() && opening.under_way(3).is_none());
        assert!(begun.has_changed().is_err() && also.has_changed().is_err());
        assert!(opening.begin(1).1.is_some());
    }
}
