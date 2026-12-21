//! The engine on a txlog group: the leader's commit records go through the group's log,
//! and every node, leader or follower, applies the committed ones to its own memtable.
//!
//! One [`Replica`] per group on each node. The runtime passes it the node's host events
//! ([`Replica::proposed`], [`Replica::dropped`], [`Replica::apply`]) after each node call
//! returns, then [`Replica::observe`]s the group. A commit is acknowledged
//! ([`Replica::take_acked`]) only once its entry committed and applied. On a leadership
//! change every open transaction ends; those already in the log have an unknown outcome
//! ([`Replica::take_unknown`]), as a Postgres client sees when the server dies during
//! `COMMIT`. A commit whose window is dropped or overwritten fails for certain
//! ([`Replica::take_failed`]). A new leader begins nothing until it has applied every entry
//! up to the start of its term, so its snapshots and commit timestamps lie above every
//! earlier commit, and serves only while it holds its Raft read lease, so a deposed leader
//! never hands out a snapshot that misses a newer leader's acknowledged commit.

use std::collections::{BTreeSet, VecDeque};

use pscale_raft::ProposeError;
use pscale_raft::{Index, Role, Term};
use pscale_sim::LogDisk;
use pscale_txlog::{
    Applied, Batch, Ciphers, ConfigRequest, Dropped, GroupId, Host, Node, SealError,
};

use crate::{Commit, CommitLog, CommitRecord, Engine, RecordError, Settings, TxnError, TxnId};

/// The database a key belongs to: keys begin with its 8-byte big-endian id.
fn db_of(key: &[u8]) -> u64 {
    let id: [u8; 8] = key
        .get(..8)
        .and_then(|b| b.try_into().ok())
        .expect("a key begins with its database's 8-byte id");
    u64::from_be_bytes(id)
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
    /// A committed record failed to replay: the memtable lacks it, so this engine never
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
    unknown: Vec<TxnId>,
    scratch: Vec<u8>,
    /// The first committed record that failed to replay: the group must stop.
    fault: Option<RecordError>,
    /// Databases whose key was revoked while their records committed: the engine lacks them.
    parked: BTreeSet<u64>,
}

/// Hands one commit record to the node: the engine's [`CommitLog`] for one call. Window
/// events of the call wait in `deferred` until the record's window is known.
struct Submit<'a, D: LogDisk, C: Ciphers, H: Host> {
    node: &'a mut Node<D, C>,
    host: Deferring<'a, H>,
    group: GroupId,
    scratch: &'a mut Vec<u8>,
    at: Option<(u64, u32)>,
}

/// Forwards every host call, keeping a copy of window events for the replica.
struct Deferring<'a, H: Host> {
    inner: &'a mut H,
    events: Vec<WindowEvent>,
}

enum WindowEvent {
    Proposed(u64, Term, Index),
    Dropped(u64, Dropped),
}

impl<H: Host> Host for Deferring<'_, H> {
    fn send(&mut self, to: pscale_raft::NodeId, batch: Batch) {
        self.inner.send(to, batch);
    }
    fn sync(&mut self) {
        self.inner.sync();
    }
    fn apply(&mut self, a: Applied<'_>) {
        // A submit only closes a window; what commits arrives in a later call.
        debug_assert!(false, "nothing applies during a submit");
        self.inner.apply(a);
    }
    fn proposed(&mut self, group: GroupId, window: u64, term: Term, index: Index) {
        self.events.push(WindowEvent::Proposed(window, term, index));
        self.inner.proposed(group, window, term, index);
    }
    fn dropped(&mut self, group: GroupId, window: u64, why: Dropped) {
        self.events.push(WindowEvent::Dropped(window, why));
        self.inner.dropped(group, window, why);
    }
    fn config(&mut self, req: ConfigRequest) {
        self.inner.config(req);
    }
    fn fault(&mut self, group: GroupId, index: Index, err: SealError) {
        self.inner.fault(group, index, err);
    }
    fn change_refused(&mut self, group: GroupId, why: ProposeError) {
        self.inner.change_refused(group, why);
    }
    fn parked(&mut self, group: GroupId, index: Index, db: u64) {
        self.inner.parked(group, index, db);
    }
}

impl<D: LogDisk, C: Ciphers, H: Host> CommitLog for Submit<'_, D, C, H> {
    // Kept out of line so a profile can tell the log's hand-off from the engine's commit
    // (scripts/txlog-vs-pg.sh): one call per commit.
    #[inline(never)]
    fn append(&mut self, record: &CommitRecord) {
        let Some((key, _)) = record.writes.first() else {
            return;
        };
        self.scratch.clear();
        record.encode_into(self.scratch);
        self.at = self
            .node
            .submit(&mut self.host, self.group, db_of(key), self.scratch)
            .ok();
    }
}

/// A host for the node's calls that hands the replica its events as they happen, without
/// copying a record, and forwards every call to the runtime's host too.
pub struct ReplicaHost<'a, H: Host> {
    replica: &'a mut Replica,
    inner: &'a mut H,
}

impl<H: Host> Host for ReplicaHost<'_, H> {
    fn send(&mut self, to: pscale_raft::NodeId, batch: Batch) {
        self.inner.send(to, batch);
    }
    fn sync(&mut self) {
        self.inner.sync();
    }
    fn apply(&mut self, a: Applied<'_>) {
        if let Err(e) = self.replica.apply(&a) {
            self.replica.fault.get_or_insert(e);
            self.replica.faulted = true;
        }
        self.inner.apply(a);
    }
    fn proposed(&mut self, group: GroupId, window: u64, term: Term, index: Index) {
        self.replica.proposed(window, term, index);
        self.inner.proposed(group, window, term, index);
    }
    fn dropped(&mut self, group: GroupId, window: u64, why: Dropped) {
        self.replica.dropped(window, why);
        self.inner.dropped(group, window, why);
    }
    fn config(&mut self, req: ConfigRequest) {
        self.inner.config(req);
    }
    fn fault(&mut self, group: GroupId, index: Index, err: SealError) {
        self.inner.fault(group, index, err);
    }
    fn change_refused(&mut self, group: GroupId, why: ProposeError) {
        self.inner.change_refused(group, why);
    }
    fn parked(&mut self, group: GroupId, index: Index, db: u64) {
        if group == self.replica.group {
            self.replica.parked.insert(db);
        }
        self.inner.parked(group, index, db);
    }
}

impl Replica {
    /// The engine of `group` on this node, with an empty memtable: the node applies its log
    /// from the start.
    pub fn new(settings: Settings, group: GroupId) -> Self {
        Self {
            engine: Engine::new(settings, pscale_clock::Timestamp::ZERO),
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
            unknown: Vec::new(),
            scratch: Vec::new(),
            fault: None,
            parked: BTreeSet::new(),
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

    fn serves(&self) -> bool {
        self.serving && self.lease && !self.faulted
    }

    /// Physical time for the engine's clock, before each call.
    pub fn advance(&mut self, now: pscale_sim::SimTime) {
        self.engine.advance(now);
    }

    /// The memtable this node applied, leader or follower.
    pub fn memtable(&self) -> &pscale_bucket::Memtable {
        self.engine.memtable()
    }

    /// `COMMIT` of `id` through the group's log on `node`. A transaction with writes is
    /// [`Commit::Pending`] until [`Replica::take_acked`] lists it, or
    /// [`Replica::take_failed`] if its window never commits. If the node refuses the record
    /// (no longer leader, a revoked key), `id` alone fails with `40001`.
    ///
    /// # Panics
    ///
    /// If a written key does not begin with an 8-byte database id.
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
            scratch: &mut self.scratch,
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
        for e in events {
            match e {
                WindowEvent::Proposed(w, t, i) => self.proposed(w, t, i),
                WindowEvent::Dropped(w, why) => self.dropped(w, why),
            }
        }
        Ok(c)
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
            if self.engine.abort_committing(id) {
                self.failed.push((id, err));
            }
        }
        txns.clear();
        self.spare.push(txns);
    }

    /// The node's host event: a committed record. This leader's own commit is acknowledged;
    /// any other record is replayed into the memtable.
    pub fn apply(&mut self, a: &Applied<'_>) -> Result<(), RecordError> {
        if a.group != self.group {
            return Ok(());
        }
        let at = (a.term, a.index);
        if let Some(i) = self.proposed.iter().position(|b| b.at == at) {
            let b = &mut self.proposed[i];
            if let Ok(j) = b.txns.binary_search_by_key(&a.ordinal, |&(o, _)| o) {
                let id = b.txns[j].1;
                b.left -= 1;
                if b.left == 0 {
                    let mut done = self.proposed.remove(i).expect("found");
                    done.txns.clear();
                    self.spare.push(done.txns);
                }
                self.engine.on_durable(id);
                self.acked.push(id);
                return Ok(());
            }
        }
        self.engine.replay_encoded(a.data).map(|_| ())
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
            self.leading = leader_term;
            self.serve_from = raft.last_index();
            self.serving = false;
        }
        if self.leading.is_some() && !self.serving {
            let applied = node.applied(self.group).unwrap_or(0);
            self.serving = applied >= self.serve_from;
        }
    }

    fn step_down(&mut self) {
        self.unknown.extend(self.engine.step_down());
        for b in self.windows.drain(..).chain(self.proposed.drain(..)) {
            let mut txns = b.txns;
            txns.clear();
            self.spare.push(txns);
        }
        self.serving = false;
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

    /// Commits acknowledged since the last call: their entries committed and applied.
    pub fn take_acked(&mut self) -> std::vec::Drain<'_, TxnId> {
        self.acked.drain(..)
    }

    /// Commits whose outcome is unknown since the last call: in the log when this engine
    /// stepped down. Each committed if its entry did, and is then in the memtable.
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
