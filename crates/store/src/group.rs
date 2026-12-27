//! What the lock guards: the log's node, and of each group its replica, its sessions and the commits
//! that wait.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use pscale_clock::Timestamp;
use pscale_raft::{Index, NodeId, ProposeError, Term};
use pscale_sim::SimTime;
use pscale_txlog::{Applied, Batch, ConfigRequest, Dropped, GroupId, Host, Node, SealError};
use pscale_txn::{RecordError, Replica, ReplicaHost, TxnId};

use crate::StoreError;
use crate::carry::Said;
use crate::disk::StagedDisk;
use crate::keys::Keys;
use crate::part::Remote;
use crate::waiter::Waiter;

/// What the node asked of its runtime. A sole voter sends nothing and asks for no config record.
#[derive(Debug, Default)]
pub(crate) struct Events {
    /// A flush is staged.
    pub(crate) sync: bool,
    /// What to send once the lock is free.
    pub(crate) out: Vec<(NodeId, Batch)>,
    /// Requests to the config store.
    pub(crate) asks: Vec<ConfigRequest>,
    /// A group stopped at an entry it cannot open.
    pub(crate) fault: Option<SealError>,
}

impl Host for Events {
    fn send(&mut self, to: NodeId, batch: Batch) {
        self.out.push((to, batch));
    }
    fn sync(&mut self) {
        self.sync = true;
    }
    fn reset(&mut self, _: GroupId) {}
    fn apply(&mut self, _: Applied<'_>) {}
    fn proposed(&mut self, _: GroupId, _: u64, _: Term, _: Index) {}
    fn dropped(&mut self, _: GroupId, _: u64, _: Dropped) {}
    fn config(&mut self, req: ConfigRequest) {
        // A question still waiting is asked once: what it finds is as new as can be.
        let waits = matches!(req, ConfigRequest::Read { .. }) && self.asks.contains(&req);
        if !waits {
            self.asks.push(req);
        }
    }
    fn fault(&mut self, _: GroupId, _: Index, e: SealError) {
        self.fault = Some(e);
    }
    fn parked(&mut self, _: GroupId, _: Index, _: u64) {}
    fn change_refused(&mut self, _: GroupId, _: ProposeError) {}
}

/// Tells each group's replica what happened to it. Any call on the node may move any group.
pub(crate) struct Hosts<'a> {
    before: &'a mut [Group],
    /// Those after one that hears for itself.
    after: &'a mut [Group],
    io: &'a mut Events,
}

impl<'a> Hosts<'a> {
    fn all(groups: &'a mut [Group], io: &'a mut Events) -> Self {
        Self {
            before: groups,
            after: &mut [],
            io,
        }
    }

    fn of(&mut self, group: GroupId) -> Option<ReplicaHost<'_, Events>> {
        let mut all = self.before.iter_mut().chain(self.after.iter_mut());
        let g = all.find(|g| g.id == group)?;
        Some(g.replica.host(self.io))
    }
}

impl Host for Hosts<'_> {
    fn send(&mut self, to: NodeId, batch: Batch) {
        self.io.send(to, batch);
    }
    fn sync(&mut self) {
        self.io.sync();
    }
    fn entry(&mut self, group: GroupId, term: Term, index: Index) {
        if let Some(mut h) = self.of(group) {
            h.entry(group, term, index);
        }
    }
    fn reset(&mut self, group: GroupId) {
        if let Some(mut h) = self.of(group) {
            h.reset(group);
        }
    }
    fn committed(&mut self, group: GroupId, term: Term, index: Index) -> bool {
        self.of(group)
            .is_some_and(|mut h| h.committed(group, term, index))
    }
    fn apply(&mut self, a: Applied<'_>) {
        if let Some(mut h) = self.of(a.group) {
            h.apply(a);
        }
    }
    fn proposed(&mut self, group: GroupId, window: u64, term: Term, index: Index) {
        if let Some(mut h) = self.of(group) {
            h.proposed(group, window, term, index);
        }
    }
    fn dropped(&mut self, group: GroupId, window: u64, why: Dropped) {
        if let Some(mut h) = self.of(group) {
            h.dropped(group, window, why);
        }
    }
    fn config(&mut self, req: ConfigRequest) {
        self.io.config(req);
    }
    fn fault(&mut self, group: GroupId, index: Index, e: SealError) {
        self.io.fault(group, index, e);
    }
    fn parked(&mut self, group: GroupId, index: Index, db: u64) {
        if let Some(mut h) = self.of(group) {
            h.parked(group, index, db);
        }
    }
    fn change_refused(&mut self, group: GroupId, why: ProposeError) {
        self.io.change_refused(group, why);
    }
}

/// One group of this node.
pub(crate) struct Group {
    pub(crate) id: GroupId,
    pub(crate) replica: Replica,
    /// Whom to wake, by open transaction.
    pub(crate) sessions: BTreeMap<TxnId, Arc<Waiter>>,
    /// Commits in the log without an outcome yet, oldest first.
    pub(crate) committing: VecDeque<TxnId>,
    /// Scratch of [`Group::settle`].
    settled: Vec<(TxnId, Result<(), StoreError>)>,
    /// The term it serves in.
    pub(crate) serving: Option<Term>,
    /// A session was woken since the last [`State::settle`].
    woke: bool,
}

impl Group {
    pub(crate) fn new(id: GroupId, replica: Replica) -> Self {
        Self {
            id,
            replica,
            sessions: BTreeMap::new(),
            committing: VecDeque::new(),
            settled: Vec::new(),
            serving: None,
            woke: false,
        }
    }

    /// Files the commits that are settled, and wakes whom that or a lost leadership released.
    fn settle(&mut self) {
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
        for id in self.replica.take_deadlocked() {
            if let Some(w) = self.sessions.get(&id) {
                w.pick();
                self.woke = true;
            }
        }
        let serving = self.replica.tenure().map(|t| t.fence().term);
        if serving != self.serving {
            // Whoever waits for a lock or a commit asks again, and learns that nobody will come.
            self.wake_all();
            self.serving = serving;
        }
        self.wake();
    }

    /// Tells a commit's session its outcome, if it still has one, and forgets it.
    fn file(&mut self, id: TxnId, outcome: Result<(), StoreError>) {
        // Nearly always the oldest: windows commit in order.
        if let Some(at) = self.committing.iter().position(|c| *c == id) {
            self.committing.remove(at);
        }
        if let Some(w) = self.sessions.remove(&id) {
            w.tell(outcome);
            self.woke = true;
        }
    }

    pub(crate) fn wake(&mut self) {
        let Some(e) = self.replica.engine() else {
            return;
        };
        for id in e.take_woken() {
            if let Some(w) = self.sessions.get(&id) {
                w.wake();
                self.woke = true;
            }
        }
    }

    fn wake_all(&mut self) {
        self.sessions.values().for_each(|w| w.wake());
        self.woke |= !self.sessions.is_empty();
    }

    /// Whoever waits learns that the store stopped, a commit on its way that its outcome is
    /// unknown.
    fn stop(&mut self) {
        while let Some(&id) = self.committing.front() {
            self.file(id, Err(StoreError::Unknown));
        }
        self.wake_all();
    }
}

/// Everything the lock guards.
pub(crate) struct State {
    pub(crate) node: Node<StagedDisk, Keys>,
    pub(crate) io: Events,
    pub(crate) groups: Vec<Group>,
    /// What the groups here have to say to those that other nodes lead.
    /// Each with that node, if this one has a voter of the group and knows its leader.
    pub(crate) said: Vec<(Option<NodeId>, Said)>,
    /// The first commit found lately that someone waits for until the clocks are past it.
    pub(crate) shows: Option<Timestamp>,
    /// Who holds the lock woke a session: that may wait for this very thread to run it.
    pub(crate) woke: bool,
    /// Questions to prepare that go to a part along with its last write.
    pub(crate) asked: Vec<(Arc<Remote>, pscale_txn::Message)>,
    /// There are other nodes.
    pub(crate) linked: bool,
    /// The transactions of spread databases begun by sessions here.
    pub(crate) named: u64,
    /// The session that began the last transaction.
    pub(crate) session: Option<u64>,
    /// Until when others than that one count as at work.
    pub(crate) shared_until: SimTime,
    /// The time up to which the log's clock has ticked.
    pub(crate) ticked: SimTime,
    /// A thread is writing a flush outside the lock.
    pub(crate) flushing: bool,
    /// The last flush was quick.
    pub(crate) quick: bool,
    /// The flush under way is small and the last one was quick.
    pub(crate) brief: bool,
    /// The first record that a replica could not apply.
    fault: Option<RecordError>,
    /// The log or the replay failed: nothing is served until a restart.
    pub(crate) stopped: bool,
}

impl State {
    pub(crate) fn new(
        node: Node<StagedDisk, Keys>,
        groups: Vec<Group>,
        now: SimTime,
        linked: bool,
    ) -> Self {
        Self {
            node,
            io: Events::default(),
            groups,
            said: Vec::new(),
            shows: None,
            woke: false,
            asked: Vec::new(),
            linked,
            named: 0,
            session: None,
            shared_until: SimTime::ZERO,
            ticked: now,
            flushing: false,
            quick: false,
            brief: false,
            fault: None,
            stopped: false,
        }
    }

    /// A call on the node, and what follows from it for every group.
    pub(crate) fn call<R>(
        &mut self,
        f: impl FnOnce(&mut Node<StagedDisk, Keys>, &mut Hosts<'_>) -> R,
    ) -> R {
        let r = f(
            &mut self.node,
            &mut Hosts::all(&mut self.groups, &mut self.io),
        );
        self.settle_all();
        self.carry();
        r
    }

    /// The same by the replica of the group at `at`; the caller then calls [`State::settle`]
    /// and [`State::carry`].
    pub(crate) fn of<R>(
        &mut self,
        at: usize,
        f: impl FnOnce(&mut Replica, &mut Node<StagedDisk, Keys>, &mut Hosts<'_>) -> R,
    ) -> R {
        let (before, rest) = self.groups.split_at_mut(at);
        let (group, after) = rest.split_first_mut().expect("a group of this store");
        let io = &mut self.io;
        f(
            &mut group.replica,
            &mut self.node,
            &mut Hosts { before, after, io },
        )
    }

    #[inline]
    pub(crate) fn note_shows(&mut self, shows: Option<Timestamp>) {
        if shows.is_some() {
            self.shows = self.shows.into_iter().chain(shows).min();
        }
    }

    /// Settles every group, and so finds anew what waits for the clocks.
    pub(crate) fn settle_all(&mut self) {
        self.shows = None;
        for at in 0..self.groups.len() {
            self.settle(at);
        }
    }

    /// Follows the role of the group at `at`, drops the log folds made needless, and files the
    /// commits that are settled.
    pub(crate) fn settle(&mut self, at: usize) {
        self.of(at, |r, node, others| {
            r.observe(node);
            r.pursue(node, others);
            r.purge(node, others);
        });
        let group = &mut self.groups[at];
        self.fault = group.replica.take_fault().or(self.fault);
        group.settle();
        self.woke |= std::mem::take(&mut group.woke);
        let shows = group.replica.shows();
        self.note_shows(shows);
        if self.node.failed() || self.io.fault.is_some() || self.fault.is_some() {
            self.stop();
        }
    }

    /// Why the store stopped, in words.
    pub(crate) fn why(&self) -> String {
        match (self.io.fault, self.fault) {
            (Some(SealError::Version(v)), _) => {
                format!("its entries are in format {v}, which is not read any more")
            }
            (Some(e), _) => format!("{e:?}"),
            (None, Some(f)) => f.to_string(),
            (None, None) => "the log failed".to_owned(),
        }
    }

    /// A session that waits for its commit, to write the next flush.
    pub(crate) fn next_writer(&self) -> Option<&Arc<Waiter>> {
        self.groups.iter().find_map(|g| {
            let mut ids = g.committing.iter();
            ids.find_map(|id| g.sessions.get(id))
        })
    }

    /// Wakes one if there is something to write.
    pub(crate) fn hand_over(&self) {
        if let Some(w) = self.next_writer()
            && (self.io.sync || self.node.has_open_window())
        {
            w.hand_over();
        }
    }

    /// Ends the store.
    pub(crate) fn stop(&mut self) {
        self.stopped = true;
        self.groups.iter_mut().for_each(Group::stop);
    }
}
