//! The node's host calls as a replica sees them: the ones made while it submits a record, and
//! those of every other call.

use pscale_raft::{Index, ProposeError, Term};
use pscale_sim::LogDisk;
use pscale_txlog::{
    Applied, Batch, Ciphers, ConfigRequest, Dropped, GroupId, Host, Node, SealError,
};

use super::{Replica, db_of};
use crate::{CommitLog, CommitRecord};

/// Hands one commit record to the node: the engine's [`CommitLog`] for one call. Window
/// events of the call wait in `deferred` until the record's window is known.
pub(super) struct Submit<'a, D: LogDisk, C: Ciphers, H: Host> {
    pub(super) node: &'a mut Node<D, C>,
    pub(super) host: Deferring<'a, H>,
    pub(super) group: GroupId,
    pub(super) at: Option<(u64, u32)>,
}

/// Forwards every host call, keeping a copy of window events for the replica.
pub(super) struct Deferring<'a, H: Host> {
    pub(super) inner: &'a mut H,
    pub(super) events: Vec<WindowEvent>,
}

pub(super) enum WindowEvent {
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
    fn reset(&mut self, group: GroupId) {
        self.inner.reset(group);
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
        let Some(key) = record.first_key() else {
            return;
        };
        let len = record.encoded_len();
        let write = |to: &mut Vec<u8>| record.encode_into(to);
        let (host, db) = (&mut self.host, db_of(key));
        self.at = self.node.submit_with(host, self.group, db, len, write).ok();
    }
}

/// A host for the node's calls that hands the replica its events as they happen, without
/// copying a record, and forwards every call to the runtime's host too.
pub struct ReplicaHost<'a, H: Host> {
    pub(super) replica: &'a mut Replica,
    pub(super) inner: &'a mut H,
}

impl<H: Host> Host for ReplicaHost<'_, H> {
    fn send(&mut self, to: pscale_raft::NodeId, batch: Batch) {
        self.inner.send(to, batch);
    }
    fn sync(&mut self) {
        self.inner.sync();
    }
    fn entry(&mut self, group: GroupId, term: Term, index: Index) {
        self.replica.entry(group, term, index);
        self.inner.entry(group, term, index);
    }
    fn reset(&mut self, group: GroupId) {
        if group == self.replica.group {
            self.replica.reset();
        }
        self.inner.reset(group);
    }
    fn committed(&mut self, group: GroupId, term: Term, index: Index) -> bool {
        self.replica.committed(group, term, index) || self.inner.committed(group, term, index)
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
            self.replica.engine.park(db, index);
        }
        self.inner.parked(group, index, db);
    }
}
