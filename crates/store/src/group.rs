//! The group behind its lock: start and replay, the engine's turn, commits and flushes.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::{Arc, RwLock, RwLockWriteGuard};
use std::time::Duration;

use pscale_logstore::OpenError;
use pscale_raft::{Config, Index, Membership, NodeId, ProposeError, Term};
use pscale_sim::{Clock, Entropy, LogDisk, SimTime};
use pscale_txlog::{Applied, Batch, ConfigRequest, Dropped, GroupId, Host, Node, SealError};
use pscale_txn::{BeginOptions, Commit, Engine, Isolation, Replica, TxnId};
use tokio::sync::Notify;

use crate::StoreError;
use crate::disk::{SharedDisk, StagedDisk};
use crate::files::{Buckets, FileSettings};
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
    /// Seeds the election timeouts.
    pub seed: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            txn: pscale_txn::Settings::default(),
            log: pscale_txlog::Settings::default(),
            seed: 1,
        }
    }
}

/// What the node asked of its runtime. A sole voter sends nothing and has no config store.
#[derive(Debug, Default)]
pub(crate) struct Events {
    /// A flush is staged.
    sync: bool,
    /// The group stopped at an entry it cannot open.
    fault: Option<SealError>,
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
    fn fault(&mut self, _: GroupId, _: Index, e: SealError) {
        self.fault = Some(e);
    }
    fn parked(&mut self, _: GroupId, _: Index, _: u64) {}
    fn change_refused(&mut self, _: GroupId, _: ProposeError) {}
}

/// Everything the lock guards.
pub(crate) struct State {
    pub(crate) replica: Replica,
    pub(crate) node: Node<StagedDisk, Keys>,
    pub(crate) events: Events,
    /// Whom to wake, by open transaction.
    pub(crate) sessions: BTreeMap<TxnId, Arc<Notify>>,
    /// Commits in the log without an outcome yet, oldest first.
    pub(crate) committing: VecDeque<TxnId>,
    outcomes: BTreeMap<TxnId, Result<(), StoreError>>,
    /// Scratch of [`State::settle`].
    settled: Vec<(TxnId, Result<(), StoreError>)>,
    /// The session that began the last transaction.
    session: Option<u64>,
    /// Until when others than that one count as at work.
    shared_until: SimTime,
    /// A session is writing a flush outside the lock.
    flushing: bool,
    /// The record that the replica could not apply.
    fault: Option<pscale_txn::RecordError>,
    /// The log or the replay failed: nothing is served until a restart.
    pub(crate) stopped: bool,
}

/// How long after another session's last transaction a session is the only one at work.
const ALONE_AFTER: Duration = Duration::from_secs(1);

pub(crate) struct Shared {
    pub(crate) state: RwLock<State>,
    disk: SharedDisk,
    pub(crate) clock: Box<dyn Clock + Send + Sync>,
    /// Each bucket's files; none for data kept in memory.
    pub(crate) files: Buckets,
}

/// One group on this node (see the crate docs). Clones share it.
#[derive(Clone)]
pub struct Store(pub(crate) Arc<Shared>);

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
        Self::start(disk, keys, clock, settings, None)
    }

    /// The same with the data folded into files: memory and the log hold recent commits only.
    pub fn open_with_files(
        disk: impl LogDisk + Send + 'static,
        keys: Keys,
        clock: impl Clock + Send + Sync + 'static,
        settings: Settings,
        files: FileSettings,
    ) -> Result<Self, OpenError> {
        Self::start(disk, keys, clock, settings, Some(files))
    }

    fn start(
        disk: impl LogDisk + Send + 'static,
        keys: Keys,
        clock: impl Clock + Send + Sync + 'static,
        settings: Settings,
        files: Option<FileSettings>,
    ) -> Result<Self, OpenError> {
        let disk = SharedDisk::new(Box::new(disk));
        let mut log = settings.log.clone();
        log.raft = Config {
            id: NODE,
            group: GROUP,
            // Room for the largest transaction the engine accepts, sealed, beside others.
            max_uncommitted_bytes: log
                .raft
                .max_uncommitted_bytes
                .max(settings.txn.max_write_bytes.saturating_mul(2)),
            ..log.raft
        };
        let staged = StagedDisk::new(disk.clone());
        let mut node = Node::open(NODE, staged, keys, log, Entropy::new(settings.seed))?;
        // Ignored when the disk holds the group.
        node.create_group(GROUP, Membership::new([NODE]), 0, None);
        let mut s = State {
            replica: match &files {
                Some(f) => Replica::with_files(settings.txn, GROUP, &f.layout),
                None => Replica::new(settings.txn, GROUP),
            },
            node,
            events: Events::default(),
            sessions: BTreeMap::new(),
            committing: VecDeque::new(),
            outcomes: BTreeMap::new(),
            settled: Vec::new(),
            session: None,
            shared_until: SimTime::ZERO,
            flushing: false,
            fault: None,
            stopped: false,
        };
        s.start(&clock)?;
        s.node.disk_mut().start_staging();
        Ok(Self(Arc::new(Shared {
            state: RwLock::new(s),
            disk,
            clock: Box::new(clock),
            files: files.map(Buckets::new).unwrap_or_default(),
        })))
    }

    /// Starts a transaction whose waits end after `limits`.
    pub fn begin(&self, opts: BeginOptions, limits: Limits) -> Result<Txn, StoreError> {
        let notify = Arc::new(Notify::new());
        let tracked = opts.isolation == Isolation::Serializable;
        let mut g = self.lock();
        let id = self.turn(&mut g, |e| e.begin(opts))?;
        if limits.session.is_none() || limits.session != g.session {
            g.session = limits.session;
            g.shared_until = self.0.clock.now() + ALONE_AFTER;
        }
        g.sessions.insert(id, Arc::clone(&notify));
        Ok(Txn::new(self.clone(), id, notify, limits, tracked))
    }

    /// Bytes of data in memory, counted against `txn.max_memory_bytes`.
    pub fn memory_bytes(&self) -> Result<usize, StoreError> {
        self.with(|e| e.memory_bytes())
    }

    /// Advances the log's clock by one tick (10 ms) and flushes what nobody else does: a commit
    /// whose session went away. The runtime calls it on a timer; an error says that the store
    /// stopped, and the process must restart.
    pub fn tick(&self) -> Result<(), StoreError> {
        let mut g = self.lock();
        let s = &mut *g;
        if s.stopped {
            return Err(StoreError::Stopped);
        }
        s.replica.advance(self.0.clock.now());
        s.node.tick(&mut s.replica.host(&mut s.events));
        s.settle();
        if !s.flushing && (s.events.sync || !s.committing.is_empty()) {
            g = self.flush(g, None);
        }
        if g.stopped {
            return Err(StoreError::Stopped);
        }
        // Freed without the lock: it takes time in proportion to what was folded.
        let gone = g.replica.take_gone();
        drop(g);
        drop(gone);
        Ok(())
    }

    pub(crate) fn lock(&self) -> RwLockWriteGuard<'_, State> {
        self.0.state.write().unwrap_or_else(|poisoned| {
            // The panic may have left the engine half changed: nobody uses it again, and
            // whoever waits is told.
            let mut g = poisoned.into_inner();
            if !g.stopped {
                g.stop();
            }
            g
        })
    }

    /// One operation on the engine, then wakes whom it released.
    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut Engine) -> R) -> Result<R, StoreError> {
        self.turn(&mut self.lock(), f)
    }

    /// A read that changes nothing, beside others like it; `None` where `f` says that it has more
    /// to do, or the store does not serve.
    pub(crate) fn shared<R>(&self, f: impl FnOnce(&Engine) -> Option<R>) -> Option<R> {
        let s = self.0.state.read().ok()?;
        if s.stopped {
            return None;
        }
        f(s.replica.shared()?)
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

    /// Forgets `id`'s session, and rolls it back if it is still open.
    pub(crate) fn end(&self, id: TxnId, rollback: bool) {
        let mut g = self.lock();
        g.sessions.remove(&id);
        g.outcomes.remove(&id);
        if rollback {
            // Refused by a store that stopped or lost its leadership: both ended it already.
            let _ = self.turn(&mut g, |e| e.rollback(id));
        }
        if !g.flushing {
            // The next flush may have been this session's to write.
            g.hand_over();
        }
    }

    /// Hands `id`'s commit to the log. `Some` if it needs no flush.
    pub(crate) fn submit(&self, id: TxnId) -> Result<Option<Commit>, StoreError> {
        let mut g = self.lock();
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
    pub(crate) fn outcome(&self, id: TxnId) -> Committing {
        let mut g = self.lock();
        if !g.outcomes.contains_key(&id) && !g.flushing {
            g = self.flush(g, Some(id));
        }
        match g.outcomes.remove(&id) {
            Some(r) => Committing::Done(r),
            // It stopped before this commit was handed over or after its outcome was told.
            None if g.stopped => Committing::Done(Err(StoreError::Unknown)),
            None => Committing::Wait,
        }
    }

    /// Closes the open window and makes what is staged durable, writing without the lock, until
    /// `id`'s commit has its outcome (one flush for the timer's `None`); then hands the next
    /// window to the session that has waited longest for it, so no session flushes for others
    /// longer than it waits for itself.
    fn flush<'a>(
        &'a self,
        mut g: RwLockWriteGuard<'a, State>,
        id: Option<TxnId>,
    ) -> RwLockWriteGuard<'a, State> {
        if g.stopped {
            return g;
        }
        let s = &mut *g;
        if !s.events.sync {
            s.node.close_windows(&mut s.replica.host(&mut s.events));
            s.settle();
        }
        while !g.stopped && std::mem::take(&mut g.events.sync) {
            let Some(mut flush) = g.node.disk_mut().take() else {
                break;
            };
            g.flushing = true;
            let alone = flush.is_small() && g.shared_until <= self.0.clock.now();
            drop(g);
            let broken = Broken(self);
            // Meanwhile this thread serves nobody: a session that comes now waits for one short
            // write and its sync.
            let r = if alone {
                self.0.disk.flush(&mut flush)
            } else {
                blocking(|| self.0.disk.flush(&mut flush))
            };
            std::mem::forget(broken);
            g = self.lock();
            g.flushing = false;
            if g.stopped {
                break;
            }
            let s = &mut *g;
            s.node.disk_mut().done(flush, r);
            s.replica.advance(self.0.clock.now());
            // A failed sync stops the node, which `settle` sees.
            let _ = s.node.synced(&mut s.replica.host(&mut s.events));
            s.settle();
            if id.is_none_or(|id| s.outcomes.contains_key(&id)) {
                break;
            }
        }
        g.hand_over();
        g
    }
}

/// Dropped by a panic while flushing: the flush it had taken is lost, so the store stops.
struct Broken<'a>(&'a Store);

impl Drop for Broken<'_> {
    fn drop(&mut self) {
        self.0.lock().stop();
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
                let why = match (self.events.fault, self.fault) {
                    (Some(SealError::Version(v)), _) => {
                        format!("its entries are in format {v}, which is not read any more")
                    }
                    (Some(e), _) => format!("{e:?}"),
                    (None, Some(f)) => f.to_string(),
                    (None, None) => "the log failed".to_owned(),
                };
                return Err(io::Error::other(format!("the log does not replay: {why}")));
            }
            if self.replica.engine().is_some() {
                return Ok(());
            }
        }
        Err(io::Error::other("the group did not elect this node"))
    }

    /// After a call on the node: follows its role, drops the log folds made needless, and files
    /// the commits it settled.
    pub(crate) fn settle(&mut self) {
        self.replica.observe(&self.node);
        self.replica.purge(&mut self.node, &mut self.events);
        self.fault = self.replica.take_fault().or(self.fault);
        if self.node.failed() || self.events.fault.is_some() || self.fault.is_some() {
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

    /// Wakes the oldest commit's session, to write the next flush.
    fn hand_over(&self) {
        if let Some(n) = self.committing.iter().find_map(|id| self.sessions.get(id)) {
            n.notify_one();
        }
    }

    /// Ends the store: whoever waits learns that it stopped, a commit on its way that its
    /// outcome is unknown.
    pub(crate) fn stop(&mut self) {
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
