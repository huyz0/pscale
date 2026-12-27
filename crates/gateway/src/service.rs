//! What a node offers its connections: its users, its databases and what sessions share.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use pscale_catalog::{Database, Groups, Unnamed};
use pscale_crypto::SecureRandom;
use pscale_exec::ops::Helpers;
use pscale_exec::scalar::session::Session as Calls;
use pscale_sim::{Clock, SimTime};
use pscale_sql::cache::PlanCache;
use pscale_store::{Fragments, Store, StoreError};
use pscale_wire::scram::Verifier;
use pscale_wire::startup::Startup;
use pscale_wire::{CancelFlag, PgError, Service};

use crate::databases::{DIRECTORY, Databases};
use crate::error::{Result, elsewhere};
use crate::fragments::{Ran, Runner};
use crate::host::{Caller, Lent};
use crate::opened::{Opened, Used};
use crate::search::{Keeper, Searches};
use crate::session::Session;
use crate::shares::{Own, Shares};
use crate::source::sizes::Sizes;
use crate::stop::{Deadlines, Stop};

/// How the sessions of a node run.
#[derive(Clone, Debug)]
pub struct Settings {
    /// What one query may keep in memory (hash tables, sorts), in bytes.
    pub query_memory: usize,
    /// What all queries of the node may keep in memory together, in bytes. One database gets four fifths of
    /// it at most.
    pub all_query_memory: usize,
    /// What one database's cached plans may hold, in bytes.
    pub plan_cache: usize,
    /// What one session's prepared statements and savepoints may take, in bytes.
    pub session_memory: usize,
    /// `max_connections`: sessions past it are refused.
    pub max_connections: usize,
    /// The threads that help long queries with idle cores.
    pub helpers: Option<Helpers>,
    /// Where the tables of a spread database go that name no group.
    pub unnamed_tables: Unnamed,
    /// How long a statement waits for a search index that is being opened or takes many commits, if a
    /// scan of the table takes less. After that it scans, and the index goes on.
    pub search_wait: Duration,
    /// A database that nobody has used for so long is closed; zero for never.
    pub close_idle: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            query_memory: 256 << 20,
            all_query_memory: 1 << 30,
            plan_cache: 16 << 20,
            session_memory: 64 << 20,
            max_connections: 100,
            helpers: None,
            unnamed_tables: Unnamed::Home,
            search_wait: Duration::from_millis(20),
            close_idle: Duration::from_secs(60),
        }
    }
}

/// A database with what its sessions share.
pub(crate) struct Open {
    pub(crate) data: Arc<Database>,
    pub(crate) plans: Mutex<PlanCache>,
    pub(crate) sizes: Sizes,
    /// Its part of what the node has.
    pub(crate) own: Arc<Own>,
    /// What keeps its search indexes, on a server that has any.
    pub(crate) keeper: Option<Arc<Keeper>>,
}

impl Used for Open {
    /// A commit or an index that somebody began and left goes on with the keeper, and a helper's part
    /// of a query with the database.
    fn is_used(&self) -> bool {
        let own = 1 + usize::from(self.keeper.is_some());
        let kept = |k: &Arc<Keeper>| Arc::strong_count(k) > 1;
        self.keeper.as_ref().is_some_and(kept) || Arc::strong_count(&self.data) > own
    }
}

/// What this process counts and keeps of the databases, as long as it leads their group: another
/// leader gives out ids and changes catalogs too, so a later term begins anew.
pub(crate) struct Tenure {
    term: u64,
    /// The group in this term alone.
    pub(crate) store: Store,
    open: Opened<Open>,
    next_row: AtomicI64,
}

/// What every session of the node shares.
pub(crate) struct Shared {
    pub(crate) settings: Settings,
    pub(crate) deadlines: Arc<Deadlines>,
    pub(crate) databases: Databases,
    searches: Option<Searches>,
    /// What each database has of the node.
    shares: Arc<Shares>,
    clock: Box<dyn Clock + Send + Sync>,
    /// Makes a session its source of random bytes.
    random: Randoms,
    sessions: AtomicUsize,
    /// Queries in `pg_sleep`.
    asleep: Arc<AtomicUsize>,
    /// How many were ever opened: the last one's number.
    opened: AtomicU64,
    /// Of the fragments that other nodes sent.
    ran: Arc<Ran>,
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
        open: &Arc<Open>,
        lent: &Arc<Lent>,
        stop: &Arc<Stop>,
    ) -> Arc<Calls> {
        let node = Arc::clone(self);
        let caller = Caller {
            database: database.into(),
            open: Arc::downgrade(open),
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

    /// Database `id`, one of `node`'s. One that is open costs a look in memory.
    async fn open(
        &self,
        id: u64,
        node: &Shared,
    ) -> std::result::Result<Arc<Open>, pscale_catalog::Error> {
        let open = async || {
            let groups = Groups {
                all: node.databases.groups().to_vec(),
                unnamed: node.settings.unnamed_tables,
            };
            let data = Database::open_among(self.store.clone(), id, groups).await?;
            let data = Arc::new(data);
            let searches = node.searches.as_ref();
            let keeper = searches.and_then(|s| Keeper::new(s, &data, self.term));
            Ok(Open {
                data,
                plans: Mutex::new(PlanCache::new(node.settings.plan_cache)),
                sizes: Sizes::default(),
                own: node.shares.of(id),
                keeper,
            })
        };
        self.open.get(id, open).await
    }
}

/// A group of this node.
struct Group {
    store: Store,
    /// The last term served.
    tenure: Mutex<Option<Arc<Tenure>>>,
}

/// The SQL service of one node over the databases of its groups.
pub struct Gateway {
    shared: Arc<Shared>,
    groups: BTreeMap<u64, Group>,
    users: BTreeMap<String, Verifier>,
    secret: [u8; 32],
}

impl Gateway {
    /// Serves the databases of `store`, the server's only group, to `users`, as [`Self::among`] says.
    pub fn new(
        store: Store,
        clock: impl Clock + Send + Sync + 'static,
        users: BTreeMap<String, Verifier>,
        secret: [u8; 32],
        random: Randoms,
        settings: Settings,
    ) -> Self {
        let groups = BTreeMap::from([(DIRECTORY, store.clone())]);
        let databases = Databases::alone(store);
        Self::among(groups, databases, clock, users, secret, random, settings)
    }

    /// Serves to `users` those of `databases` that are in `groups`, each while this node leads its group. `clock` counts
    /// from 1970-01-01, and `secret` is a random value that stays the same from start to start.
    /// `random` makes each session the source of its UUIDs and of what it seeds `random()` with.
    pub fn among(
        groups: BTreeMap<u64, Store>,
        databases: Databases,
        clock: impl Clock + Send + Sync + 'static,
        users: BTreeMap<String, Verifier>,
        secret: [u8; 32],
        random: Randoms,
        settings: Settings,
    ) -> Self {
        let group = |store| Group {
            store,
            tenure: Mutex::default(),
        };
        Gateway {
            shared: Arc::new(Shared {
                shares: Arc::new(Shares::new(settings.all_query_memory)),
                settings,
                deadlines: Arc::default(),
                databases,
                searches: None,
                clock: Box::new(clock),
                random,
                sessions: AtomicUsize::new(0),
                asleep: Arc::default(),
                opened: AtomicU64::new(0),
                ran: Arc::default(),
            }),
            groups: groups.into_iter().map(|(g, s)| (g, group(s))).collect(),
            users,
            secret,
        }
    }

    /// The same with search indexes, which `searches` keeps. Before it serves anybody.
    #[must_use]
    pub fn with_searches(mut self, searches: Searches) -> Self {
        if let Some(shared) = Arc::get_mut(&mut self.shared) {
            shared.searches = Some(searches);
        }
        self
    }

    /// What runs the fragments of plans that other nodes send, for [`Store::run_fragments`].
    pub fn fragments(&self) -> Arc<dyn Fragments> {
        let settings = &self.shared.settings;
        Arc::new(Runner::new(
            settings.helpers.clone(),
            settings.query_memory,
            Arc::clone(&self.shared.shares),
            Arc::clone(&self.shared.ran),
        ))
    }

    /// What they did so far.
    pub fn ran(&self) -> Arc<Ran> {
        Arc::clone(&self.shared.ran)
    }

    /// The deadlines of its statements, which the node's clock ticks.
    pub fn deadlines(&self) -> Arc<Deadlines> {
        Arc::clone(&self.shared.deadlines)
    }

    /// How its sessions run.
    pub fn settings(&self) -> &Settings {
        &self.shared.settings
    }

    /// The server's databases.
    pub fn databases(&self) -> &Databases {
        &self.shared.databases
    }

    /// What this node keeps of each group, in the last term that it served it in.
    fn tenures(&self) -> impl Iterator<Item = Arc<Tenure>> {
        let last = |g: &Group| {
            let last = g.tenure.lock().unwrap_or_else(PoisonError::into_inner);
            last.clone()
        };
        self.groups.values().filter_map(last)
    }

    /// Closes the databases that nobody has used for [`Settings::close_idle`]: how many. The node calls it again and
    /// again, with the time since any fixed start; one is closed by the second call after its time.
    /// That time says when a database is closed, not that it may be: one in use never is.
    pub fn close_idle(&self, now: Duration) -> usize {
        let after = self.shared.settings.close_idle;
        if after.is_zero() {
            return 0;
        }
        self.tenures().map(|t| t.open.close_idle(now, after)).sum()
    }

    /// How many databases are open.
    pub fn open_databases(&self) -> usize {
        self.tenures().map(|t| t.open.len()).sum()
    }

    /// What this node keeps of `group` in the term it serves it in.
    fn tenure(&self, group: &Group) -> std::result::Result<Arc<Tenure>, StoreError> {
        let (term, store) = group.store.in_this_term().ok_or(StoreError::NotServing)?;
        let mut last = group.tenure.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(t) = last.as_ref().filter(|t| t.term >= term) {
            // One of a later term if this node has just come to lead again: then `term` is over.
            return Ok(Arc::clone(t));
        }
        let new = Arc::new(Tenure {
            term,
            store,
            open: Opened::default(),
            next_row: AtomicI64::new(since_epoch(self.shared.clock.now()).max(1)),
        });
        *last = Some(Arc::clone(&new));
        Ok(new)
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
        let Some(home) = self.databases().find(&startup.database).await? else {
            let e = format!("database \"{}\" does not exist", startup.database);
            return crate::error::fail(b"3D000", e);
        };
        let group = self.groups.get(&home.group).ok_or(StoreError::NotServing)?;
        let elsewhere = |e| elsewhere(&group.store, e);
        let tenure = self.tenure(group).map_err(|e| elsewhere(e.into()))?;
        let open = tenure.open(home.id, &self.shared).await;
        let db = open.map_err(elsewhere)?;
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
#[path = "../../store/tests/common/mod.rs"]
mod common;

#[cfg(test)]
mod tests {
    use super::*;

    struct Still;

    impl Clock for Still {
        fn now(&self) -> SimTime {
            SimTime::from_nanos(EPOCH)
        }
    }

    /// AC-741: a part of a query that a helper has not let go of yet has the database only.
    #[test]
    fn whoever_has_the_data_keeps_a_database_open() {
        common::run(async {
            let store = common::open(&common::Disk::default());
            let random: Randoms = || unreachable!("no session begins");
            let g = Gateway::new(
                store,
                Still,
                BTreeMap::new(),
                [7; 32],
                random,
                Settings::default(),
            );
            g.databases().ensure_here("d").await.unwrap();
            let home = g.databases().find("d").await.unwrap().unwrap();
            let tenure = g.tenure(&g.groups[&DIRECTORY]).unwrap();
            let open = tenure.open(home.id, &g.shared).await.ok().unwrap();
            let data = Arc::clone(&open.data);
            drop(open);
            let sweep = |s| g.close_idle(Duration::from_secs(s));
            assert_eq!((sweep(0), sweep(100), g.open_databases()), (0, 0, 1));
            drop(data);
            assert_eq!((sweep(200), sweep(259), sweep(260)), (0, 0, 1));
            assert_eq!(g.open_databases(), 0);
        });
    }

    #[test]
    fn time_is_counted_from_the_year_2000() {
        assert_eq!(since_epoch(SimTime::from_nanos(EPOCH + 5)), 5);
        assert_eq!(since_epoch(SimTime::from_nanos(EPOCH - 5)), -5);
    }
}
