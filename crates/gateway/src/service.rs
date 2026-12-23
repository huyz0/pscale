//! What a node offers its connections: its users, its databases and what sessions share.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

use pscale_catalog::{Database, Directory};
use pscale_crypto::SecureRandom;
use pscale_exec::scalar::session::Session as Calls;
use pscale_sim::{Clock, SimTime};
use pscale_sql::cache::PlanCache;
use pscale_store::{Store, StoreError};
use pscale_wire::scram::Verifier;
use pscale_wire::startup::Startup;
use pscale_wire::{CancelFlag, PgError, Service};

use crate::error::{Failure, Result};
use crate::host::{Caller, Lent};
use crate::session::Session;
use crate::stop::{Deadlines, Stop};

/// How the sessions of a node run.
#[derive(Clone, Debug)]
pub struct Settings {
    /// What one query may keep in memory (hash tables, sorts), in bytes.
    pub query_memory: usize,
    /// What one database's cached plans may hold, in bytes.
    pub plan_cache: usize,
    /// What one session's prepared statements and savepoints may take, in bytes.
    pub session_memory: usize,
    /// `max_connections`: sessions past it are refused.
    pub max_connections: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            query_memory: 256 << 20,
            plan_cache: 16 << 20,
            session_memory: 64 << 20,
            max_connections: 100,
        }
    }
}

/// A database with what its sessions share.
pub(crate) struct Open {
    pub(crate) data: Arc<Database>,
    pub(crate) plans: Mutex<PlanCache>,
}

/// What this process counts and keeps of the databases, as long as it leads their group: another
/// leader gives out ids and changes catalogs too, so a later term begins anew.
pub(crate) struct Tenure {
    term: u64,
    /// The group in this term alone.
    pub(crate) store: Store,
    pub(crate) directory: Directory,
    open: Mutex<BTreeMap<u64, Arc<Open>>>,
    next_row: AtomicI64,
}

/// What every session of the node shares.
pub(crate) struct Shared {
    pub(crate) settings: Settings,
    pub(crate) deadlines: Arc<Deadlines>,
    clock: Box<dyn Clock + Send + Sync>,
    /// Makes a session its source of random bytes.
    random: Randoms,
    sessions: AtomicUsize,
    /// Queries in `pg_sleep`.
    asleep: Arc<AtomicUsize>,
    /// How many were ever opened: the last one's number.
    opened: AtomicU64,
}

/// Makes sources of random bytes that nobody can foretell: one for each session.
pub type Randoms = fn() -> Box<dyn SecureRandom + Send>;

/// A session counted, until dropped.
pub(crate) struct Place(Arc<Shared>);

impl Place {
    pub(crate) fn node(&self) -> Arc<Shared> {
        Arc::clone(&self.0)
    }

    /// A number no other session has.
    pub(crate) fn number(&self) -> u64 {
        self.0.opened.fetch_add(1, Relaxed)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.0.sessions.fetch_sub(1, Relaxed);
    }
}

/// Postgres's epoch, 2000-01-01, in nanoseconds since the clock's, 1970-01-01.
const EPOCH: u64 = 946_684_800_000_000_000;

fn since_epoch(t: SimTime) -> i64 {
    i64::try_from(t.as_nanos()).unwrap_or(i64::MAX) - EPOCH as i64
}

impl Shared {
    /// The time, as microseconds since 2000-01-01.
    pub(crate) fn now(&self) -> i64 {
        since_epoch(self.clock.now()).div_euclid(1_000)
    }

    /// What the volatile functions of one session of `database` read.
    pub(crate) fn calls(
        self: &Arc<Self>,
        database: &str,
        lent: &Arc<Lent>,
        stop: &Arc<Stop>,
    ) -> Arc<Calls> {
        let node = Arc::clone(self);
        let caller = Caller {
            database: database.into(),
            lent: Arc::clone(lent),
            stop: Arc::clone(stop),
            asleep: Arc::clone(&self.asleep),
        };
        let calls = Calls::new(Box::new(move || node.now()), (self.random)());
        Arc::new(calls.with_host(Box::new(caller)))
    }

    pub(crate) fn max_connections(&self) -> usize {
        self.settings.max_connections
    }
}

impl Tenure {
    /// An id for a row of a table without a primary key. They begin at the clock's nanoseconds,
    /// past any that an earlier leader gave unless the clock went back; the insert notices.
    pub(crate) fn next_row_id(&self) -> i64 {
        self.next_row.fetch_add(1, Relaxed)
    }

    /// `data`, its plans kept in `budget` bytes.
    fn open(&self, data: Arc<Database>, budget: usize) -> Arc<Open> {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(open.entry(data.id()).or_insert_with(|| {
            Arc::new(Open {
                data,
                plans: Mutex::new(PlanCache::new(budget)),
            })
        }))
    }
}

/// The SQL service of one node over one group's databases.
pub struct Gateway {
    shared: Arc<Shared>,
    store: Store,
    /// The last term served, while its first session waits for it to be read too.
    tenure: tokio::sync::Mutex<Option<Arc<Tenure>>>,
    users: BTreeMap<String, Verifier>,
    secret: [u8; 32],
}

impl Gateway {
    /// Serves the databases of `store` to `users`, while this node leads their group. `clock` counts
    /// from 1970-01-01, and `secret` is a random value that stays the same from start to start.
    /// `random` makes each session the source of its UUIDs and of what it seeds `random()` with.
    pub fn new(
        store: Store,
        clock: impl Clock + Send + Sync + 'static,
        users: BTreeMap<String, Verifier>,
        secret: [u8; 32],
        random: Randoms,
        settings: Settings,
    ) -> Self {
        Gateway {
            shared: Arc::new(Shared {
                settings,
                deadlines: Arc::default(),
                clock: Box::new(clock),
                random,
                sessions: AtomicUsize::new(0),
                asleep: Arc::default(),
                opened: AtomicU64::new(0),
            }),
            store,
            tenure: tokio::sync::Mutex::default(),
            users,
            secret,
        }
    }

    /// The deadlines of its statements, which the node's clock ticks.
    pub fn deadlines(&self) -> Arc<Deadlines> {
        Arc::clone(&self.shared.deadlines)
    }

    /// What was read in this term, read now if this is its first use.
    async fn tenure(&self) -> std::result::Result<Arc<Tenure>, pscale_catalog::Error> {
        let refused = || StoreError::NotServing;
        // Not only under the lock: a client at the wrong node must not wait for a catalog.
        self.store.in_this_term().ok_or_else(refused)?;
        let mut last = self.tenure.lock().await;
        let (term, store) = self.store.in_this_term().ok_or_else(refused)?;
        if let Some(t) = &*last
            && t.term == term
        {
            return Ok(Arc::clone(t));
        }
        let new = Arc::new(Tenure {
            term,
            store: store.clone(),
            directory: Directory::open(store).await?,
            open: Mutex::default(),
            next_row: AtomicI64::new(since_epoch(self.shared.clock.now()).max(1)),
        });
        *last = Some(Arc::clone(&new));
        Ok(new)
    }

    /// Creates database `name` unless it exists.
    pub async fn ensure_database(
        &self,
        name: &str,
    ) -> std::result::Result<(), pscale_catalog::Error> {
        let directory = &self.tenure().await?.directory;
        if directory.find(name).await?.is_none() {
            directory.create(name).await?;
        }
        Ok(())
    }

    /// Says who leads instead, if it is known.
    fn elsewhere(&self, e: pscale_catalog::Error) -> Failure {
        let refused = matches!(e, pscale_catalog::Error::Store(StoreError::NotServing));
        let mut e = PgError::from(Failure::from(e));
        if refused
            && !self.store.leads()
            && let Some(n) = self.store.leader()
        {
            e.hint = Some(format!("Node {n} serves the databases.").into());
        }
        e.into()
    }

    /// `again` for a session that ran at another node, which refuses no client more.
    async fn session(
        &self,
        startup: &Startup,
        cancel: CancelFlag,
        again: bool,
    ) -> std::result::Result<Session, PgError> {
        let opened = self.opened(startup, cancel, again).await;
        opened.map_err(|e| {
            let mut e = PgError::from(e);
            e.severity = pscale_wire::Severity::Fatal;
            e
        })
    }

    async fn opened(&self, startup: &Startup, cancel: CancelFlag, again: bool) -> Result<Session> {
        // Counted first: two at once cannot both take the last place.
        let taken = self.shared.sessions.fetch_add(1, Relaxed);
        let place = Place(Arc::clone(&self.shared));
        if taken >= self.shared.settings.max_connections && !again {
            return crate::error::fail(b"53300", "sorry, too many clients already");
        }
        let tenure = self.tenure().await.map_err(|e| self.elsewhere(e))?;
        let found = tenure.directory.find(&startup.database).await;
        let Some(data) = found.map_err(|e| self.elsewhere(e))? else {
            let e = format!("database \"{}\" does not exist", startup.database);
            return crate::error::fail(b"3D000", e);
        };
        let db = tenure.open(data, self.shared.settings.plan_cache);
        Session::new(place, tenure, db, startup, cancel)
    }
}

impl Service for Gateway {
    type Session = Session;

    fn verifier(&self, user: &str, _: &str) -> Option<Verifier> {
        self.users.get(user).cloned()
    }

    fn mock_secret(&self) -> [u8; 32] {
        self.secret
    }

    async fn open(
        &self,
        startup: &Startup,
        _: u32,
        cancel: CancelFlag,
    ) -> std::result::Result<Session, PgError> {
        self.session(startup, cancel, false).await
    }

    async fn reopen(
        &self,
        startup: &Startup,
        _: u32,
        cancel: CancelFlag,
    ) -> std::result::Result<Session, PgError> {
        self.session(startup, cancel, true).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_is_counted_from_the_year_2000() {
        assert_eq!(since_epoch(SimTime::from_nanos(EPOCH + 5)), 5);
        assert_eq!(since_epoch(SimTime::from_nanos(EPOCH - 5)), -5);
    }
}
