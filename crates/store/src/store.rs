//! The store's lock and what is done under it: the engine's turn, commits and flushes.

use std::io;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use pscale_clock::Timestamp;
use pscale_logstore::OpenError;
use pscale_raft::{Config, Membership, NodeId, Term};
use pscale_sim::{Clock, Entropy, LogDisk};
use pscale_txlog::{GroupId, Node};
use pscale_txn::{Commit, Engine, Replica, TxnId};

use crate::StoreError;
use crate::carry::Others;
use crate::disk::{SharedDisk, StagedDisk};
use crate::due::Due;
use crate::files::{Buckets, FileSettings};
use crate::group::{Group, State};
use crate::keys::Keys;
use crate::lock::Asking;
use crate::locked::Locked;
use crate::member::Member;
use crate::part::Fragments;
use crate::part::behind::Parts;
use crate::time::{Time, elect};
use crate::txn::{Ended, blocking};
use crate::waiter::Waiter;

/// The one group of a single-node store.
const GROUP: GroupId = 1;
const NODE: NodeId = 1;

/// How a store runs.
#[derive(Clone, Debug)]
pub struct Settings {
    /// The engine's limits.
    pub txn: pscale_txn::Settings,
    /// The log's settings; the group's own id and node are the store's.
    pub log: pscale_txlog::Settings,
    /// Seeds the election timeouts.
    pub seed: u64,
    /// How wrong the clock may be at most, if that is known. Databases spread over groups take no
    /// writes without it.
    pub clock_error: Option<Duration>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            txn: pscale_txn::Settings::default(),
            log: pscale_txlog::Settings::default(),
            seed: 1,
            clock_error: None,
        }
    }
}

/// A group this node votes in.
#[derive(Clone)]
pub struct GroupSettings {
    /// Its id, unique in the cluster.
    pub id: GroupId,
    /// The nodes that vote in it when it is made.
    pub voters: Vec<NodeId>,
    /// Where its data is folded to; without it all of it stays in memory.
    pub files: Option<FileSettings>,
}

/// How long a flush may take for the next one to keep its thread: several times what handing the
/// other sessions to another thread costs, and little enough for them to wait.
pub(crate) const QUICK: Duration = Duration::from_micros(200);

pub(crate) struct Shared {
    pub(crate) state: RwLock<State>,
    pub(crate) asking: Asking,
    disk: SharedDisk,
    pub(crate) clock: Time,
    pub(crate) due: Due,
    /// Each group's buckets' files; none for data kept in memory.
    files: Vec<Buckets>,
    /// Each group's id.
    pub(crate) ids: Vec<GroupId>,
    /// When it began, by its clock: what it names its transactions by.
    pub(crate) start: u64,
    /// What runs fragments that other nodes send.
    pub(crate) fragments: OnceLock<Arc<dyn Fragments>>,
    /// How it reaches the groups' other members, on a server of several nodes.
    pub(crate) member: Option<Member>,
    /// The parts of other nodes' transactions.
    pub(crate) parts: Parts,
}

/// One group on this node (see the crate docs). Clones share it.
#[derive(Clone)]
pub struct Store {
    pub(crate) all: Arc<Shared>,
    /// Which of the node's groups.
    pub(crate) at: usize,
    /// The only term it begins transactions in, if it is bound to one.
    pub(crate) term: Option<Term>,
}

/// What `COMMIT` found when it last looked.
pub(crate) enum Committing {
    /// Its session is forgotten.
    Done(Result<Ended, StoreError>),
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
        let group = GroupSettings {
            id: GROUP,
            voters: vec![NODE],
            files,
        };
        let s = Self::of(disk, keys, clock, settings, vec![group], None)?;
        {
            let mut g = s.lock();
            // Nobody waits yet, so each flush is written at once.
            g.node.disk_mut().stage(false);
            elect(&mut g, &s.all.clock)?;
            g.node.disk_mut().stage(true);
        }
        Ok(s)
    }

    /// Opens the node's groups; none of them serves yet.
    pub(crate) fn of(
        disk: impl LogDisk + Send + 'static,
        keys: Keys,
        clock: impl Clock + Send + Sync + 'static,
        settings: Settings,
        groups: Vec<GroupSettings>,
        member: Option<Member>,
    ) -> Result<Self, OpenError> {
        let disk = SharedDisk::new(Box::new(disk));
        let mut log = settings.log.clone();
        // Room for the largest transaction the engine accepts, sealed, beside others.
        let room = settings.txn.max_write_bytes.saturating_mul(2);
        log.raft = Config {
            max_uncommitted_bytes: log.raft.max_uncommitted_bytes.max(room),
            ..log.raft
        };
        let (id, now) = match &member {
            Some(m) => (m.node, m.uptime.now()),
            None => (NODE, clock.now()),
        };
        let staged = StagedDisk::new(disk.clone());
        let mut node = Node::open(id, staged, keys, log, Entropy::new(settings.seed))?;
        if let Some(g) = node.groups().find(|g| groups.iter().all(|s| s.id != *g)) {
            let e = format!("the log holds group {g}, which this node is no member of");
            return Err(io::Error::other(e).into());
        }
        let (mut all, mut files) = (Vec::new(), Vec::new());
        for g in groups {
            // Ignored when the disk holds the group.
            node.create_group(g.id, Membership::new(g.voters), 0, None);
            let replica = match &g.files {
                Some(f) => Replica::with_files(settings.txn, g.id, &f.layout),
                None => Replica::new(settings.txn, g.id),
            };
            all.push(Group::new(g.id, replica));
            files.push(g.files.map(Buckets::new).unwrap_or_default());
        }
        node.disk_mut().stage(true);
        let all = Shared {
            ids: all.iter().map(|g| g.id).collect(),
            start: clock.now().as_nanos(),
            state: RwLock::new(State::new(node, all, now, member.is_some())),
            asking: Asking::default(),
            disk,
            clock: Time {
                clock: Box::new(clock),
                error: settings.clock_error,
            },
            due: Due::default(),
            files,
            fragments: OnceLock::new(),
            member,
            parts: Parts::default(),
        };
        Ok(Self {
            all: Arc::new(all),
            at: 0,
            term: None,
        })
    }

    pub(crate) fn files(&self) -> &Buckets {
        &self.all.files[self.at]
    }

    /// Bytes of data in memory, counted against `txn.max_memory_bytes`.
    pub fn memory_bytes(&self) -> Result<usize, StoreError> {
        self.with(|e| e.memory_bytes())
    }

    /// The oldest snapshot some session still reads by: versions of rows since then are kept.
    pub fn oldest_view(&self) -> Result<Option<Timestamp>, StoreError> {
        self.with(|e| e.oldest_view())
    }

    /// Advances the log's clock (by one tick of 10 ms, or on a server of several nodes to the time
    /// it is) and flushes what nobody else does: a commit whose session went away. The runtime calls
    /// it on a timer for each node; an error says that the store stopped, and the process must
    /// restart.
    pub fn tick(&self) -> Result<(), StoreError> {
        let mut g = self.lock();
        if g.stopped {
            return Err(StoreError::Stopped);
        }
        self.all.clock.tell_all(&mut g.groups);
        // Each ends with the session or the pipe it is for.
        g.groups.iter_mut().for_each(|g| g.replica.keep_all());
        match &self.all.member {
            Some(m) => m.catch_up(&mut g),
            None => g.call(|node, host| node.tick(host)),
        }
        let commits = g.groups.iter().any(|g| !g.committing.is_empty());
        let open = commits || g.node.has_open_window();
        if !g.flushing && (g.io.sync || open) {
            g = self.flush(g, None);
        }
        if g.stopped {
            return Err(StoreError::Stopped);
        }
        // Freed without the lock: it takes time in proportion to what was folded.
        let gone = g.groups.iter_mut().map(|g| g.replica.take_gone());
        let gone: Vec<_> = gone.filter(|gone| !gone.is_empty()).collect();
        drop(g);
        drop(gone);
        if let Some(m) = &self.all.member {
            m.peers.push();
        }
        Ok(())
    }

    /// One operation on the engine, then wakes whom it released.
    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut Engine) -> R) -> Result<R, StoreError> {
        self.turn(&mut self.lock(), f)
    }

    pub(crate) fn turn<R>(
        &self,
        s: &mut State,
        f: impl FnOnce(&mut Engine) -> R,
    ) -> Result<R, StoreError> {
        if s.stopped {
            return Err(StoreError::Stopped);
        }
        self.keep_time(s);
        let g = &mut s.groups[self.at];
        self.all.clock.tell(&mut g.replica);
        let e = g.replica.engine().ok_or(StoreError::NotServing)?;
        let r = f(e);
        g.wake();
        // Who waits now may wait for the clocks.
        let shows = g.replica.shows();
        s.note_shows(shows);
        Ok(r)
    }

    /// What a session held is let go, whether or not the group serves now.
    pub(crate) fn release(&self, f: impl FnOnce(&mut Engine)) {
        self.let_go(&mut self.lock(), f);
    }

    fn let_go(&self, s: &mut State, f: impl FnOnce(&mut Engine)) {
        if s.stopped {
            return;
        }
        let g = &mut s.groups[self.at];
        self.all.clock.tell(&mut g.replica);
        f(g.replica.letting_go());
        g.wake();
    }

    /// Before the node counts on its leases: a process that was held up has lost them, and finds out
    /// by its clock.
    pub(crate) fn keep_time(&self, s: &mut State) {
        if let Some(m) = &self.all.member
            && m.is_late(s)
        {
            m.catch_up(s);
        }
    }

    /// Forgets `id`'s session, and rolls it back if it is still open.
    pub(crate) fn end(&self, id: TxnId, rollback: bool) {
        let mut s = self.lock();
        let g = &mut s.groups[self.at];
        g.sessions.remove(&id);
        if rollback {
            self.let_go(&mut s, |e| {
                // Refused where a lost leadership ended it.
                let _ = e.rollback(id);
            });
        }
        if !s.flushing {
            // The next flush may have been this session's to write.
            s.hand_over();
        }
    }

    /// Hands `id`'s commit to the log and, if nobody flushes, flushes it, all in one hold of the
    /// lock but for the disk's part.
    ///
    /// With `others`, the parts of other groups in a database and how many writes were posted to each,
    /// theirs too. None, and nothing is done, while one in doubt writes the same key without a lock
    /// ([`pscale_txn::Engine::meets_doubt`]). Nor is anything done if it is [`StoreError::NotServing`]: the
    /// node leads and does not serve for the moment.
    pub(crate) fn commit(
        &self,
        id: TxnId,
        waiter: &Waiter,
        others: &mut Option<Others>,
    ) -> Result<Option<Committing>, StoreError> {
        let mut g = self.lock();
        let s = &mut *g;
        if s.stopped {
            return Err(StoreError::Stopped);
        }
        self.keep_time(s);
        let r = &mut s.groups[self.at].replica;
        self.all.clock.tell(r);
        if r.engine()
            .is_some_and(|e| e.meets_doubt(id, others.is_some()))
        {
            return Ok(None);
        }
        if r.is_leader() && r.shared().is_none() {
            return Err(StoreError::NotServing);
        }
        let mut held = Vec::new();
        let c = s.of(self.at, |r, node, host| match others.take() {
            None => r.commit(id, node, host),
            Some(o) => {
                held = o.held;
                let goes_on = r.commit_with(id, o.db, o.parts, node, host)?;
                Ok(match goes_on {
                    true => Commit::Pending(Timestamp::MAX),
                    false => Commit::RolledBack,
                })
            }
        });
        if matches!(c, Ok(Commit::Pending(_))) {
            s.groups[self.at].committing.push_back(id);
        }
        s.settle(self.at);
        s.carry();
        for part in held {
            s.ask_along(part);
        }
        let ended = match c? {
            Commit::Pending(_) => return Ok(Some(self.settled(g, waiter))),
            Commit::RolledBack => Ended::RolledBack,
            Commit::Done(_) => Ended::Committed,
        };
        s.groups[self.at].sessions.remove(&id);
        if !s.flushing {
            s.hand_over();
        }
        Ok(Some(Committing::Done(Ok(ended))))
    }

    /// The outcome of the commit that `waiter` waits for, flushing the log if nobody does.
    pub(crate) fn outcome(&self, waiter: &Waiter) -> Committing {
        match waiter.outcome() {
            // Told before it was forgotten, so nobody can ask it for a flush after this.
            Some(r) if !waiter.is_asked() => Committing::Done(r.map(|()| Ended::Committed)),
            _ => self.settled(self.lock(), waiter),
        }
    }

    fn settled<'a>(&'a self, mut g: Locked<'a>, waiter: &Waiter) -> Committing {
        let asked = waiter.takes_over();
        if !g.flushing {
            if waiter.outcome().is_none() {
                g = self.flush(g, Some(waiter));
            } else if asked {
                // Who else has something to write may count on this session.
                g.hand_over();
            }
        }
        match waiter.outcome() {
            Some(r) => Committing::Done(r.map(|()| Ended::Committed)),
            // It stopped before this commit was handed over.
            None if g.stopped => Committing::Done(Err(StoreError::Unknown)),
            None => Committing::Wait,
        }
    }

    /// Closes the open windows and makes what is staged durable, writing without the lock, until
    /// `waiter`'s commit has its outcome or waits for others than this disk; then hands the next
    /// window to the session that has waited longest for it, so no session flushes for others
    /// longer than it waits for itself. What came meanwhile and no session waits for, a
    /// follower's entries, it writes once; if they keep coming, whoever brings the next writes
    /// them.
    pub(crate) fn flush<'a>(&'a self, mut g: Locked<'a>, waiter: Option<&Waiter>) -> Locked<'a> {
        if g.stopped {
            return g;
        }
        if !g.io.sync {
            g.call(|node, host| node.close_windows(host));
        }
        let mut again = false;
        while !g.stopped && std::mem::take(&mut g.io.sync) {
            let Some(mut flush) = g.node.disk_mut().take() else {
                break;
            };
            g.flushing = true;
            let start = self.all.clock.now();
            let small = flush.is_small();
            g.brief = small && g.quick;
            let woke = g.woke;
            let stays = small && (g.quick || g.shared_until <= start);
            drop(g);
            let broken = Broken(self);
            // Meanwhile this thread serves nobody: a session that comes now waits for one short
            // write and its sync.
            let r = if stays {
                self.all.disk.flush(&mut flush)
            } else {
                blocking(|| self.all.disk.flush(&mut flush))
            };
            std::mem::forget(broken);
            let took = self.all.clock.now().since(start);
            g = self.lock();
            g.flushing = false;
            g.quick = took <= QUICK;
            g.woke = woke;
            if g.stopped {
                break;
            }
            let s = &mut *g;
            s.node.disk_mut().done(flush, r);
            self.all.clock.tell_all(&mut s.groups);
            // A failed sync stops the node, which the groups see.
            let _ = s.call(|node, host| node.synced(host));
            let served = waiter.is_none_or(|w| w.outcome().is_some());
            if served && (s.next_writer().is_some() || again && waiter.is_some()) {
                break;
            }
            again = served;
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
