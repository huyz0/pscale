//! The group behind its mutex: start and replay, the engine's turn, commits and flushes.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};

use pscale_logstore::OpenError;
use pscale_raft::{Config, Index, Membership, NodeId, ProposeError, Term};
use pscale_sim::{Clock, Entropy, LogDisk};
use pscale_txlog::{Applied, Batch, ConfigRequest, Dropped, GroupId, Host, Node, SealError};
use pscale_txn::{BeginOptions, Commit, Engine, Replica, TxnId};
use tokio::sync::Notify;

use crate::StoreError;
use crate::disk::{SharedDisk, StagedDisk};
use crate::keys::Keys;
use crate::txn::{Limits, Txn, blocking};

/// The one group of a single-node store.
const GROUP: GroupId = 1;
const NODE: NodeId = 1;
/// Ticks a sole voter needs at most to elect itself, wait out a lease and serve.
const START_TICKS: usize = 10_000;

/// How a store runs.
#[derive(Clone, Debug)]
pub struct Settings {
    /// The engine's limits.
    pub txn: pscale_txn::Settings,
    /// The log's settings; the group's own id and node are the store's.
    pub log: pscale_txlog::Settings,
    /// Bytes of committed data held in memory before writes fail with `53200`.
    pub memtable_bytes: usize,
    /// Seeds the election timeouts.
    pub seed: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            txn: pscale_txn::Settings::default(),
            log: pscale_txlog::Settings::default(),
            memtable_bytes: 4 << 30,
            seed: 1,
        }
    }
}

/// What the node asked of its runtime. A sole voter sends nothing and has no config store.
#[derive(Debug, Default)]
struct Events {
    /// A flush is staged.
    sync: bool,
    /// The group stopped at an entry it cannot open.
    fault: bool,
}

impl Host for Events {
    fn send(&mut self, _: NodeId, _: Batch) {}
    fn sync(&mut self) {
        self.sync = true;
    }
    fn apply(&mut self, _: Applied<'_>) {}
    fn proposed(&mut self, _: GroupId, _: u64, _: Term, _: Index) {}
    fn dropped(&mut self, _: GroupId, _: u64, _: Dropped) {}
    fn config(&mut self, _: ConfigRequest) {}
    fn fault(&mut self, _: GroupId, _: Index, _: SealError) {
        self.fault = true;
    }
    fn parked(&mut self, _: GroupId, _: Index, _: u64) {}
    fn change_refused(&mut self, _: GroupId, _: ProposeError) {}
}

/// Everything the mutex guards.
pub(crate) struct State {
    replica: Replica,
    node: Node<StagedDisk, Keys>,
    events: Events,
    /// Whom to wake, by open transaction.
    sessions: BTreeMap<TxnId, Arc<Notify>>,
    /// Commits in the log without an outcome yet, oldest first.
    committing: VecDeque<TxnId>,
    outcomes: BTreeMap<TxnId, Result<(), StoreError>>,
    /// Scratch of [`State::settle`].
    settled: Vec<(TxnId, Result<(), StoreError>)>,
    /// A session is writing a flush outside the mutex.
    flushing: bool,
    /// The log or the replay failed: nothing is served until a restart.
    stopped: bool,
    memtable_bytes: usize,
}

struct Shared {
    state: Mutex<State>,
    disk: SharedDisk,
    clock: Box<dyn Clock + Send + Sync>,
}

/// One group on this node (see the crate docs). Clones share it.
#[derive(Clone)]
pub struct Store(Arc<Shared>);

/// What `COMMIT` found when it last looked.
pub(crate) enum Committing {
    Done(Result<(), StoreError>),
    /// Someone else flushes; wait to be woken.
    Wait,
}

impl Store {
    /// Opens the store in `disk`: replays the log, becomes the group's leader and serves. A new
    /// disk gets an empty group. Blocks on the disk; nobody else can be waiting yet.
    pub fn open(
        disk: impl LogDisk + Send + 'static,
        keys: Keys,
        clock: impl Clock + Send + Sync + 'static,
        settings: Settings,
    ) -> Result<Self, OpenError> {
        let disk = SharedDisk::new(Box::new(disk));
        let mut log = settings.log.clone();
        log.raft = Config {
            id: NODE,
            group: GROUP,
            ..log.raft
        };
        let staged = StagedDisk::new(disk.clone());
        let mut node = Node::open(NODE, staged, keys, log, Entropy::new(settings.seed))?;
        // Ignored when the disk holds the group.
        node.create_group(GROUP, Membership::new([NODE]), 0, None);
        let mut s = State {
            replica: Replica::new(settings.txn, GROUP),
            node,
            events: Events::default(),
            sessions: BTreeMap::new(),
            committing: VecDeque::new(),
            outcomes: BTreeMap::new(),
            settled: Vec::new(),
            flushing: false,
            stopped: false,
            memtable_bytes: settings.memtable_bytes,
        };
        s.start(&clock)?;
        s.node.disk_mut().start_staging();
        Ok(Self(Arc::new(Shared {
            state: Mutex::new(s),
            disk,
            clock: Box::new(clock),
        })))
    }

    /// Starts a transaction whose waits end after `limits`.
    pub fn begin(&self, opts: BeginOptions, limits: Limits) -> Result<Txn, StoreError> {
        let notify = Arc::new(Notify::new());
        let mut g = self.lock()?;
        let id = self.turn(&mut g, |e| e.begin(opts))?;
        g.sessions.insert(id, Arc::clone(&notify));
        Ok(Txn::new(self.clone(), id, notify, limits))
    }

    /// Bytes of committed data in memory.
    pub fn memtable_bytes(&self) -> Result<usize, StoreError> {
        Ok(self.lock()?.replica.memtable().bytes())
    }

    /// Advances the log's clock by one tick (10 ms) and flushes what nobody else does: a commit
    /// whose session went away. The runtime calls it on a timer.
    pub fn tick(&self) -> Result<(), StoreError> {
        let mut g = self.lock()?;
        let s = &mut *g;
        s.replica.advance(self.0.clock.now());
        s.node.tick(&mut s.replica.host(&mut s.events));
        s.settle();
        if !s.flushing && (s.events.sync || !s.committing.is_empty()) {
            self.flush(g);
        }
        Ok(())
    }

    fn lock(&self) -> Result<MutexGuard<'_, State>, StoreError> {
        // A panic under the mutex may have left the engine half changed.
        self.0.state.lock().map_err(|_| StoreError::Stopped)
    }

    /// One operation on the engine, then wakes whom it released.
    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut Engine) -> R) -> Result<R, StoreError> {
        self.turn(&mut *self.lock()?, f)
    }

    fn turn<R>(&self, s: &mut State, f: impl FnOnce(&mut Engine) -> R) -> Result<R, StoreError> {
        if s.stopped {
            return Err(StoreError::Stopped);
        }
        s.replica.advance(self.0.clock.now());
        let e = s.replica.engine().ok_or(StoreError::NotServing)?;
        let r = f(e);
        s.wake();
        Ok(r)
    }

    /// The same for an operation that adds data: refused at the memtable's cap.
    pub(crate) fn with_room<R>(&self, f: impl FnOnce(&mut Engine) -> R) -> Result<R, StoreError> {
        let mut g = self.lock()?;
        let cap = g.memtable_bytes;
        self.turn(&mut g, |e| {
            let full = e.memtable().bytes() + e.moved_bytes() > cap;
            (!full).then(|| f(e))
        })?
        .ok_or(StoreError::MemtableFull)
    }

    /// Forgets `id`'s session, and rolls it back if it is still open.
    pub(crate) fn end(&self, id: TxnId, rollback: bool) {
        // With the store stopped or not leading, no transaction is left to end.
        if let Ok(mut g) = self.lock() {
            g.sessions.remove(&id);
            g.outcomes.remove(&id);
            if rollback {
                let _ = self.turn(&mut g, |e| e.rollback(id));
            }
        }
    }

    /// Hands `id`'s commit to the log. `Some` if it needs no flush.
    pub(crate) fn submit(&self, id: TxnId) -> Result<Option<Commit>, StoreError> {
        let mut g = self.lock()?;
        let s = &mut *g;
        if s.stopped {
            return Err(StoreError::Stopped);
        }
        s.replica.advance(self.0.clock.now());
        let c = s.replica.commit(id, &mut s.node, &mut s.events);
        if matches!(c, Ok(Commit::Pending(_))) {
            s.committing.push_back(id);
        }
        s.settle();
        Ok(match c? {
            Commit::Pending(_) => None,
            c => Some(c),
        })
    }

    /// `id`'s outcome, flushing the log itself if nobody does.
    pub(crate) fn outcome(&self, id: TxnId) -> Result<Committing, StoreError> {
        let mut g = self.lock()?;
        if !g.outcomes.contains_key(&id) && !g.flushing {
            g = match self.flush(g) {
                Some(g) => g,
                None => return Err(StoreError::Stopped),
            };
        }
        Ok(match g.outcomes.remove(&id) {
            Some(r) => Committing::Done(r),
            None => Committing::Wait,
        })
    }

    /// Closes the open window and makes everything staged durable, writing without the mutex;
    /// then hands the next window to the session that has waited longest for it.
    fn flush<'a>(&'a self, mut g: MutexGuard<'a, State>) -> Option<MutexGuard<'a, State>> {
        if g.stopped {
            return Some(g);
        }
        let s = &mut *g;
        if !s.events.sync {
            s.node.close_windows(&mut s.replica.host(&mut s.events));
            s.settle();
        }
        while std::mem::take(&mut g.events.sync) {
            let Some(mut flush) = g.node.disk_mut().take() else {
                break;
            };
            g.flushing = true;
            drop(g);
            let r = blocking(|| self.0.disk.flush(&mut flush));
            g = self.lock().ok()?;
            let s = &mut *g;
            s.flushing = false;
            s.node.disk_mut().done(flush, r);
            s.replica.advance(self.0.clock.now());
            if s.node.synced(&mut s.replica.host(&mut s.events)).is_err() {
                s.stop();
                return Some(g);
            }
            s.settle();
        }
        if let Some(n) = g.committing.iter().find_map(|id| g.sessions.get(id)) {
            n.notify_one();
        }
        Some(g)
    }
}

impl State {
    /// Ticks until this node leads and serves: a sole voter waits for nobody, so its clock may
    /// run ahead of the wall's.
    fn start(&mut self, clock: &impl Clock) -> io::Result<()> {
        for _ in 0..START_TICKS {
            self.replica.advance(clock.now());
            self.node.tick(&mut self.replica.host(&mut self.events));
            while std::mem::take(&mut self.events.sync) {
                self.node.synced(&mut self.replica.host(&mut self.events))?;
            }
            self.settle();
            if self.stopped {
                return Err(io::Error::other("the log does not replay"));
            }
            if self.replica.engine().is_some() {
                return Ok(());
            }
        }
        Err(io::Error::other("the group did not elect this node"))
    }

    /// After a call on the node: follows its role and files the commits it settled.
    fn settle(&mut self) {
        self.replica.observe(&self.node);
        if self.events.fault || self.replica.take_fault().is_some() {
            self.stop();
        }
        let mut settled = std::mem::take(&mut self.settled);
        settled.extend(self.replica.take_acked().map(|id| (id, Ok(()))));
        let failed = self.replica.take_failed().into_iter();
        settled.extend(failed.map(|(id, e)| (id, Err(e.into()))));
        let unknown = self.replica.take_unknown().into_iter();
        settled.extend(unknown.map(|id| (id, Err(StoreError::Unknown))));
        for (id, outcome) in settled.drain(..) {
            self.file(id, outcome);
        }
        self.settled = settled;
        self.wake();
    }

    /// Ends the store: whoever waits learns that it stopped.
    fn stop(&mut self) {
        self.stopped = true;
        while let Some(&id) = self.committing.front() {
            self.file(id, Err(StoreError::Unknown));
        }
        self.sessions.values().for_each(|n| n.notify_one());
    }

    /// Records a commit's outcome and wakes its session, if it still has one.
    fn file(&mut self, id: TxnId, outcome: Result<(), StoreError>) {
        // Nearly always the oldest: windows commit in order.
        if let Some(at) = self.committing.iter().position(|c| *c == id) {
            self.committing.remove(at);
        }
        if let Some(n) = self.sessions.get(&id) {
            self.outcomes.insert(id, outcome);
            n.notify_one();
        }
    }

    fn wake(&mut self) {
        let Some(e) = self.replica.engine() else {
            return;
        };
        for id in e.take_woken() {
            if let Some(n) = self.sessions.get(&id) {
                n.notify_one();
            }
        }
    }
}
