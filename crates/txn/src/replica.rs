//! The engine on a txlog group: the leader's commit records go through the group's log,
//! and every node, leader or follower, applies the committed ones to its own memory.
//!
//! One [`Replica`] per group on each node. The runtime passes it the node's host events
//! ([`Replica::proposed`], [`Replica::dropped`], [`Replica::apply`]) after each node call
//! returns, then [`Replica::observe`]s the group. A commit is acknowledged
//! ([`Replica::take_acked`]) only once its entry committed and applied, and in a database spread
//! over groups once every clock is past it; one over several groups once every part is durably
//! prepared ([`Replica::commit_with`]). On a leadership change every open transaction that is not
//! prepared ends; those already in the log have an unknown outcome
//! ([`Replica::take_unknown`]), as a Postgres client sees when the server dies during
//! `COMMIT`. A commit whose window is dropped or overwritten fails for certain
//! ([`Replica::take_failed`]). A new leader begins nothing until it has applied every entry
//! up to the start of its term, so its snapshots and commit timestamps lie above every
//! earlier commit, and serves only while it holds its Raft read lease, so a deposed leader
//! never hands out a snapshot that misses a newer leader's acknowledged commit.

mod host;
mod message;
mod prepared;
mod spread;
mod storage;

use std::collections::{BTreeSet, VecDeque};

use pscale_clock::{Bounds, Timestamp};
use pscale_fold::Tenure;
use pscale_raft::{Index, ProposeError, Role, Term};
use pscale_sim::LogDisk;
use pscale_txlog::{Applied, Ciphers, Dropped, GroupId, Host, Node};

pub use host::ReplicaHost;
use host::{Deferring, Submit, WindowEvent};
pub use message::{Message, Place, Probe, Say, Seek, Seeker, TxnName, Way};

use crate::record::is_marked;
use crate::{Commit, Engine, Layout, RecordError, Settings, TxnError, TxnId};

/// The database a key belongs to: keys begin with its 8-byte big-endian id.
fn db_of(key: &[u8]) -> u64 {
    let id: [u8; 8] = key
        .get(..8)
        .and_then(|b| b.try_into().ok())
        .expect("a key begins with its database's 8-byte id");
    let id = u64::from_be_bytes(id);
    assert_ne!(id, storage::DB, "database 0 is the storage path's");
    id
}

/// One window's transactions: its number, its entry's term and index once proposed, its
/// (ordinal, transaction) pairs in ordinal order, and how many are not yet applied.
#[derive(Debug)]
struct Batch1 {
    window: u64,
    at: (Term, Index),
    txns: Vec<(u32, TxnId)>,
    left: usize,
}

/// A group's engine on one node.
#[derive(Debug)]
pub struct Replica {
    engine: Engine,
    group: GroupId,
    /// The term this node leads in, once it observed itself leader.
    leading: Option<Term>,
    /// The last index when it became leader: it serves once applied up to here.
    serve_from: Index,
    serving: bool,
    /// Whether the node held its Raft read lease at the last [`Replica::observe`]: a snapshot
    /// taken without it could miss commits a newer leader acknowledged.
    lease: bool,
    /// A committed record failed to replay: its memory lacks it, so this engine never
    /// serves again (the node restarts and replays).
    faulted: bool,
    /// Commits that definitely failed: their record never reached the log, or its window was
    /// dropped or overwritten.
    failed: Vec<(TxnId, TxnError)>,
    /// Transactions in this leader's open windows, oldest window first.
    windows: VecDeque<Batch1>,
    /// Transactions in this leader's proposed entries, in log order.
    proposed: VecDeque<Batch1>,
    /// Emptied batches, reused: a commit allocates nothing here once warm.
    spare: Vec<Vec<(u32, TxnId)>>,
    acked: Vec<TxnId>,
    /// Prepares and outcomes applied, with their log indexes ([`Replica::take_prepared`]).
    prepared: Vec<(TxnId, Index)>,
    unknown: Vec<TxnId>,
    scratch: Vec<u8>,
    /// The first committed record that failed to replay: the group must stop.
    fault: Option<RecordError>,
    /// Databases whose key was revoked while their records committed: the engine lacks them.
    parked: BTreeSet<u64>,
    /// Its leadership, for work on the buckets' files.
    tenure: Option<Tenure>,
    /// The newest term an applied entry had.
    log_term: Term,
    /// Storage records in the log without an outcome yet, by the ids they were given.
    records: BTreeSet<TxnId>,
    /// The log is needed from here on.
    needed_from: Index,
    /// Transactions over several groups, while it leads.
    spread: spread::Spread,
}

impl Replica {
    /// The engine of `group` on this node, with empty memory: the node applies its log
    /// from the start.
    pub fn new(settings: Settings, group: GroupId) -> Self {
        Self::with(Engine::new(settings, pscale_clock::Timestamp::ZERO), group)
    }

    /// The same with its buckets' data folded into files (decision OQ-58).
    pub fn with_files(settings: Settings, group: GroupId, layout: &Layout) -> Self {
        let engine = Engine::with_files(settings, pscale_clock::Timestamp::ZERO, layout);
        Self::with(engine, group)
    }

    fn with(engine: Engine, group: GroupId) -> Self {
        Self {
            engine,
            group,
            leading: None,
            serve_from: 0,
            serving: false,
            lease: false,
            faulted: false,
            failed: Vec::new(),
            windows: VecDeque::new(),
            proposed: VecDeque::new(),
            spare: Vec::new(),
            acked: Vec::new(),
            prepared: Vec::new(),
            unknown: Vec::new(),
            scratch: Vec::new(),
            fault: None,
            parked: BTreeSet::new(),
            tenure: None,
            log_term: 0,
            records: BTreeSet::new(),
            needed_from: 0,
            spread: spread::Spread::default(),
        }
    }

    /// Databases whose key was revoked while records of theirs committed: the engine lacks
    /// those records, so a database here is rebuilt from the object store before it is
    /// served again (OQ-50).
    pub fn parked(&self) -> &BTreeSet<u64> {
        &self.parked
    }

    /// The engine, while this node leads, holds its read lease and has applied its log up to
    /// its term's start, and no record failed to replay; `None` otherwise (the session
    /// answers as on a follower). The session refuses keys of a [`Replica::parked`] database.
    pub fn engine(&mut self) -> Option<&mut Engine> {
        self.serves().then_some(&mut self.engine)
    }

    /// The engine whether or not it serves, only to let go of what a session held: a leader without
    /// its lease may get it back, and must not keep locks or old versions for whoever has left.
    pub fn letting_go(&mut self) -> &mut Engine {
        &mut self.engine
    }

    /// The engine for what a transaction does to itself alone: what it wrote, and writes under locks that it
    /// has. A leader without its lease may do so, since the log takes no commit of a leader that is one no more.
    pub fn alone(&mut self) -> Option<&mut Engine> {
        (self.serving && !self.faulted).then_some(&mut self.engine)
    }

    /// [`Replica::engine`] for reads that change nothing.
    pub fn shared(&self) -> Option<&Engine> {
        self.serves().then_some(&self.engine)
    }

    fn serves(&self) -> bool {
        self.serving && self.lease && !self.faulted
    }

    /// Whether this node leads the group, though it may not serve yet.
    pub fn is_leader(&self) -> bool {
        self.leading.is_some()
    }

    /// Whether this node leads the group and holds commits back that not every clock is past: time
    /// alone lets it serve.
    pub fn waits_to_show(&self) -> bool {
        self.is_leader() && !self.engine.is_settled()
    }

    /// The first commit of a spread database that waits for every clock to be past it, to be answered, or
    /// shown to someone who waits: once they are, [`Replica::advance_within`] and [`Replica::pursue`] do so.
    /// Any call on the engine may change it.
    pub fn shows(&self) -> Option<Timestamp> {
        self.engine
            .shows()
            .into_iter()
            .chain(self.spread.shows())
            .min()
    }

    /// Physical time for the engine's clock, before each call.
    pub fn advance(&mut self, now: pscale_sim::SimTime) {
        self.engine.advance(now);
        self.acked.extend(self.engine.take_settled());
    }

    /// The same by a clock whose error is known, as databases spread over groups need.
    pub fn advance_within(&mut self, b: Bounds) {
        self.engine.advance_within(b);
        self.acked.extend(self.engine.take_settled());
    }

    /// The first bucket's memory as this node applied it, leader or follower.
    pub fn memory(&self) -> &pscale_bucket::Parts {
        self.engine.memory()
    }

    /// `COMMIT` of `id` through the group's log on `node`. A transaction with writes is
    /// [`Commit::Pending`] until [`Replica::take_acked`] lists it, or
    /// [`Replica::take_failed`] if its window never commits. If the node refuses the record
    /// (no longer leader, a revoked key), `id` alone fails with `40001`.
    ///
    /// # Panics
    ///
    /// If a written key does not begin with an 8-byte database id, or with 0.
    pub fn commit<D: LogDisk, C: Ciphers, H: Host>(
        &mut self,
        id: TxnId,
        node: &mut Node<D, C>,
        host: &mut H,
    ) -> Result<Commit, TxnError> {
        if !self.serves() {
            // Nothing reached the log: it ends here, not holding its locks until a step-down.
            let _ = self.engine.rollback(id);
            return Err(TxnError::NoSuchTxn);
        }
        let mut log = Submit {
            node,
            host: Deferring {
                inner: host,
                events: Vec::new(),
            },
            group: self.group,
            at: None,
        };
        let c = self.engine.commit(id, &mut log)?;
        let (at, events) = (log.at, log.host.events);
        if let Commit::Pending(_) = c {
            let Some((window, ordinal)) = at else {
                // Nothing of it reached the log; the records before it in the window stand.
                self.engine.abort_committing(id);
                return Err(TxnError::SerializationFailure);
            };
            self.enlist(window, ordinal, id);
        }
        self.replay_events(events);
        Ok(c)
    }

    /// `id` waits for record `ordinal` of `window`.
    fn enlist(&mut self, window: u64, ordinal: u32, id: TxnId) {
        match self.windows.back_mut() {
            Some(b) if b.window == window => {
                b.txns.push((ordinal, id));
                b.left += 1;
            }
            _ => {
                let mut txns = self.spare.pop().unwrap_or_default();
                txns.push((ordinal, id));
                self.windows.push_back(Batch1 {
                    window,
                    at: (0, 0),
                    txns,
                    left: 1,
                });
            }
        }
    }

    /// The window events of a submit, once its record is enlisted.
    fn replay_events(&mut self, events: Vec<WindowEvent>) {
        for e in events {
            match e {
                WindowEvent::Proposed(w, t, i) => self.proposed(w, t, i),
                WindowEvent::Dropped(w, why) => self.dropped(w, why),
            }
        }
    }

    /// The node's host event: `window` became entry (`term`, `index`).
    pub fn proposed(&mut self, window: u64, term: Term, index: Index) {
        if let Some(i) = self.windows.iter().position(|b| b.window == window) {
            let mut b = self.windows.remove(i).expect("found");
            b.at = (term, index);
            self.proposed.push_back(b);
        }
    }

    /// The node's host event: none of `window`'s records will commit. A window not proposed
    /// fails its transactions for certain, `53000` under backpressure and `40001` otherwise;
    /// the engine goes on, since no other transaction could have read their writes before
    /// they were durable. A proposed window is overwritten only after the term change that
    /// already stepped this engine down, its transactions then reported unknown.
    pub fn dropped(&mut self, window: u64, why: Dropped) {
        let Some(i) = self.windows.iter().position(|b| b.window == window) else {
            return;
        };
        let b = self.windows.remove(i).expect("found");
        let err = match why {
            Dropped::Propose(ProposeError::Backpressure) => TxnError::LogBackpressure,
            _ => TxnError::SerializationFailure,
        };
        self.fail_batch(b, err);
    }

    fn fail_batch(&mut self, b: Batch1, err: TxnError) {
        let mut txns = b.txns;
        for &(_, id) in &txns {
            if self.spread.dropped(id) {
                self.records.remove(&id);
            } else if self.records.remove(&id) || self.engine.abort_committing(id) {
                self.failed.push((id, err));
                if let Some(b) = self.branch(id) {
                    self.spread.told(&b);
                }
            }
        }
        txns.clear();
        self.spare.push(txns);
    }

    /// The node's host event: a committed record. This leader's own commit is acknowledged;
    /// any other record is replayed into memory. One of database 0 is about the buckets' files or
    /// an outcome.
    pub fn apply(&mut self, a: &Applied<'_>) -> Result<(), RecordError> {
        if a.group != self.group {
            return Ok(());
        }
        let own = self.own((a.term, a.index), a.ordinal);
        let marked = is_marked(a.data);
        if a.db == storage::DB && marked {
            return self.apply_outcome(a, own);
        }
        if a.db == storage::DB {
            self.apply_record(a)?;
            self.acked.extend(own.filter(|id| self.records.remove(id)));
            return Ok(());
        }
        if marked {
            return self.apply_prepare(a, own);
        }
        if let Some(id) = own {
            self.durable(id, a.index);
            return Ok(());
        }
        self.engine.logged(a.index);
        self.engine.replay_encoded(a.data).map(|_| ())
    }

    /// The node's host event ([`Host::committed`]): only a commit's record comes by that way.
    pub(crate) fn committed(&mut self, group: GroupId, term: Term, index: Index) -> bool {
        let own = (group == self.group).then(|| self.own((term, index), 0));
        let own = own.flatten();
        own.inspect(|id| self.durable(*id, index)).is_some()
    }

    /// The commit of `id` is the log's entry `index`, durably.
    fn durable(&mut self, id: TxnId, index: Index) {
        self.engine.logged(index);
        if self.engine.on_durable(id) {
            self.acked.push(id);
        }
    }

    /// Whose record is at `at`, if this leader submitted it.
    fn own(&mut self, at: (Term, Index), ordinal: u32) -> Option<TxnId> {
        let i = self.proposed.iter().position(|b| b.at == at)?;
        let b = &mut self.proposed[i];
        let j = b.txns.binary_search_by_key(&ordinal, |&(o, _)| o).ok()?;
        let id = b.txns[j].1;
        b.left -= 1;
        if b.left == 0 {
            let mut done = self.proposed.remove(i).expect("found");
            done.txns.clear();
            self.spare.push(done.txns);
        }
        Some(id)
    }

    /// Follows the group's role on `node` after each call: a new term or a lost leadership
    /// ends this engine's transactions; a leader serves once it applied up to its term's
    /// start.
    pub fn observe<D: LogDisk, C: Ciphers>(&mut self, node: &Node<D, C>) {
        let Some(raft) = node.raft(self.group) else {
            return;
        };
        let leader_term = (raft.role() == Role::Leader).then(|| raft.term());
        self.lease = raft.has_lease();
        if leader_term != self.leading {
            if self.leading.is_some() {
                self.step_down();
            }
            self.lead(leader_term);
            if leader_term.is_some() {
                self.engine.lead();
            }
            self.leading = leader_term;
            self.serve_from = raft.last_index();
            self.serving = false;
        }
        if self.leading.is_some() && !self.serving {
            let applied = node.applied(self.group).unwrap_or(0);
            self.serving = applied >= self.serve_from && self.engine.is_settled();
        }
        self.engine.trim(self.leading.is_some());
    }

    fn step_down(&mut self) {
        self.unknown.extend(self.engine.step_down());
        self.unknown.extend(std::mem::take(&mut self.records));
        for id in self.spread.step_down() {
            // One whose prepare was still on its way is there already.
            if !self.unknown.contains(&id) {
                self.unknown.push(id);
            }
        }
        for b in self.windows.drain(..).chain(self.proposed.drain(..)) {
            let mut txns = b.txns;
            txns.clear();
            self.spare.push(txns);
        }
        self.serving = false;
    }

    /// The log begins anew at a later entry ([`Host::reset`]): what was applied is dropped, and
    /// what follows applied to nothing, as after a restart. Ids of transactions are not reused.
    pub(crate) fn reset(&mut self) {
        self.step_down();
        self.engine.restart();
        self.prepared.clear();
        self.parked.clear();
        self.needed_from = 0;
        self.log_term = 0;
        self.lead(None);
    }

    /// The node's host for a call on this group (`tick`, `receive`, `synced`,
    /// `close_windows`): the replica sees each event as it happens, and `inner` sees all.
    pub fn host<'a, H: Host>(&'a mut self, inner: &'a mut H) -> ReplicaHost<'a, H> {
        ReplicaHost {
            replica: self,
            inner,
        }
    }

    /// A committed record that failed to replay through [`Replica::host`], if any: the
    /// group's data is no longer this log's and the node must stop serving it.
    pub fn take_fault(&mut self) -> Option<RecordError> {
        self.fault.take()
    }

    /// Commits acknowledged since the last call.
    pub fn take_acked(&mut self) -> std::vec::Drain<'_, TxnId> {
        self.acked.drain(..)
    }

    /// Commits whose outcome is unknown since the last call: in the log when this engine
    /// stepped down. Each committed if its entry did, and is then in memory.
    pub fn take_unknown(&mut self) -> Vec<TxnId> {
        std::mem::take(&mut self.unknown)
    }

    /// Windows of this engine's commits not yet applied or failed, open or proposed: zero
    /// once every commit has its outcome.
    pub fn in_flight(&self) -> usize {
        self.windows.len() + self.proposed.len()
    }

    /// Commits that failed for certain since the last call, with the error to report: none of
    /// their records will ever commit.
    pub fn take_failed(&mut self) -> Vec<(TxnId, TxnError)> {
        std::mem::take(&mut self.failed)
    }
}
