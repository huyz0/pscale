//! A node's groups over one log store: windows of records, one Raft entry per group per window,
//! one flush per node for every group, one message per destination per call, and the recovery
//! driver. Sans-I/O: the caller passes a [`Host`] that sends, syncs, applies and talks to the
//! config store, and calls back with the answers.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;

use bytes::Bytes;
use pscale_blob::Version;
use pscale_logstore::{GroupLog, LogStore, OpenError};
use pscale_raft::{
    Config, ConfigRecord, EntryKind, Epoch, Index, Membership, Message, NodeId, ProposeError, Raft,
    Ready, Recoverer, RecoveryPhase, Role, Term,
};
use pscale_sim::{Entropy, LogDisk};

use crate::host::{
    Applied, Batch, CasOrigin, ConfigRequest, Dropped, Envelope, GroupId, Host, Settings,
    SubmitError,
};
use crate::seal::{Ciphers, Sealer};

mod persist;

/// Records waiting for their window to close.
#[derive(Debug, Default)]
struct Window {
    seq: u64,
    /// The leader's term when the window's first record came in.
    term: Term,
    data: Vec<u8>,
    recs: Vec<(u64, usize, usize)>,
}

impl Window {
    /// Empties the window, keeping its buffers, as window `seq`.
    fn clear_for(&mut self, seq: u64) {
        self.seq = seq;
        self.data.clear();
        self.recs.clear();
    }
}

struct Group {
    raft: Raft,
    window: Window,
    version: Option<Version>,
    /// The highest epoch claimed in the record at `version`.
    claimed: Epoch,
    leaderless: u64,
    recoverer: Option<Recoverer>,
    stopped: bool,
    /// The last committed entry applied: every record up to it went to [`Host::apply`].
    applied: Index,
    /// A membership change waiting for the record's version.
    change: Option<(BTreeSet<NodeId>, BTreeSet<NodeId>)>,
    /// Windows this leader proposed, by (term, index): applied from their plaintext once
    /// committed, instead of opening the entry again.
    own: VecDeque<(Term, Index, Window)>,
    /// Emptied windows, reused.
    spare: Vec<Window>,
}

/// What one ready asked to persist, waiting for its flush.
struct Pending {
    group: GroupId,
    last: Option<(Term, Index)>,
    messages: Vec<Message>,
}

/// A node of the txlog (see the module docs).
pub struct Node<D: LogDisk, C: Ciphers> {
    id: NodeId,
    settings: Settings,
    store: LogStore<D>,
    groups: BTreeMap<GroupId, Group>,
    sealer: Sealer<C>,
    rng: Entropy,
    outbox: BTreeMap<NodeId, Batch>,
    /// Readies appended since the last flush began, and those of the flush in flight.
    buffered: Vec<Pending>,
    in_flight: Vec<Pending>,
    /// Message buffers of released pendings, reused.
    pool: Vec<Vec<Message>>,
    /// Group ids, reused by each pass over the groups.
    ids: Vec<GroupId>,
    /// The log failed ([`Node::failed`]).
    failed: bool,
}

impl<D: LogDisk, C: Ciphers> Node<D, C> {
    /// Opens node `id` on `disk`: every group with persisted state comes back from it.
    pub fn open(
        id: NodeId,
        disk: D,
        ciphers: C,
        settings: Settings,
        mut rng: Entropy,
    ) -> Result<Self, OpenError> {
        let (store, logs) = LogStore::open(disk, settings.store)?;
        let mut n = Self {
            id,
            store,
            groups: BTreeMap::new(),
            sealer: Sealer::new(ciphers),
            rng: rng.fork(),
            outbox: BTreeMap::new(),
            buffered: Vec::new(),
            in_flight: Vec::new(),
            pool: Vec::new(),
            ids: Vec::new(),
            failed: false,
            settings,
        };
        for (g, log) in logs {
            n.restore_group(g, log);
        }
        Ok(n)
    }

    fn cfg(&self, group: GroupId) -> Config {
        let mut c = self.settings.raft.clone();
        c.id = self.id;
        c.group = group;
        c
    }

    fn restore_group(&mut self, group: GroupId, log: GroupLog) {
        let cfg = self.cfg(group);
        let raft = Raft::restore(
            cfg,
            log.hard_state,
            log.base,
            log.base_term,
            log.entries,
            self.rng.fork(),
        )
        .expect("a persisted group restores");
        self.insert(group, raft);
    }

    fn insert(&mut self, group: GroupId, raft: Raft) {
        self.groups.insert(
            group,
            Group {
                raft,
                window: Window::default(),
                version: None,
                claimed: 0,
                leaderless: 0,
                recoverer: None,
                stopped: false,
                applied: 0,
                change: None,
                own: VecDeque::new(),
                spare: Vec::new(),
            },
        );
    }

    /// Joins a new group as a voter of `membership` at `epoch`, whose config record is at
    /// `version`. Does nothing for a group this node already has.
    pub fn create_group(
        &mut self,
        group: GroupId,
        membership: Membership,
        epoch: u64,
        version: Option<Version>,
    ) {
        if self.groups.contains_key(&group) {
            return;
        }
        let raft = Raft::new(self.cfg(group), membership, epoch, self.rng.fork())
            .expect("a valid membership");
        self.insert(group, raft);
        self.groups.get_mut(&group).expect("inserted").version = version;
    }

    /// This node.
    pub fn id(&self) -> NodeId {
        self.id
    }

    /// The group's consensus state, for checks.
    pub fn raft(&self, group: GroupId) -> Option<&Raft> {
        self.groups.get(&group).map(|g| &g.raft)
    }

    /// The groups this node holds.
    pub fn groups(&self) -> impl Iterator<Item = GroupId> + '_ {
        self.groups.keys().copied()
    }

    /// The last committed entry of `group` whose records were all applied; it stops at an
    /// entry that failed to open.
    pub fn applied(&self, group: GroupId) -> Option<Index> {
        self.groups.get(&group).map(|g| g.applied)
    }

    /// The group's recoverer on this node, if one runs.
    pub fn recoverer(&self, group: GroupId) -> Option<&Recoverer> {
        self.groups.get(&group).and_then(|g| g.recoverer.as_ref())
    }

    /// The log store, for checks.
    pub fn store(&self) -> &LogStore<D> {
        &self.store
    }

    /// The disk, to inject faults in tests.
    pub fn disk_mut(&mut self) -> &mut D {
        self.store.disk_mut()
    }

    /// Stops the node as a crash would: the disk as it stands, unsynced writes included.
    pub fn into_disk(self) -> D {
        self.store.into_disk()
    }

    /// The key source. Whoever revokes a key calls [`Self::forget_key`] too.
    pub fn ciphers_mut(&mut self) -> &mut C {
        self.sealer.ciphers_mut()
    }

    /// Drops what the node keeps of `db`'s key: part of revoking it (security §3.5).
    pub fn forget_key(&mut self, db: u64) {
        self.sealer.forget(db);
    }

    /// Adds a record of `db` to `group`'s open window; returns the window's sequence number
    /// and the record's ordinal in it. Closes the window once it reaches `window_bytes`.
    pub fn submit(
        &mut self,
        host: &mut impl Host,
        group: GroupId,
        db: u64,
        record: &[u8],
    ) -> Result<(u64, u32), SubmitError> {
        let g = self.groups.get_mut(&group).ok_or(SubmitError::NoGroup)?;
        if g.raft.role() != Role::Leader {
            return Err(SubmitError::NotLeader(g.raft.leader()));
        }
        self.sealer
            .has_keys(std::iter::once(db))
            .map_err(|_| SubmitError::NoKey(db))?;
        drop_stale_window(host, group, g);
        if record.len() >= self.settings.window_bytes && !g.window.recs.is_empty() {
            // Raft may refuse the large record; those before it must not fail with it.
            self.close(host, group);
        }
        let g = self.groups.get_mut(&group).expect("checked above");
        let w = &mut g.window;
        if w.recs.is_empty() {
            w.term = g.raft.term();
        }
        let start = w.data.len();
        w.data.extend_from_slice(record);
        w.recs.push((db, start, record.len()));
        let at = (w.seq, (w.recs.len() - 1) as u32);
        if w.data.len() >= self.settings.window_bytes {
            self.close(host, group);
            self.pump(host);
        }
        Ok(at)
    }

    /// Starts changing `group`'s membership to `voters` and `learners` on this leader. The
    /// leader reads the config record first (its version may be another leader's), then
    /// CASes it before each of the change's entries (OQ-50).
    pub fn change_membership(
        &mut self,
        host: &mut impl Host,
        group: GroupId,
        voters: BTreeSet<NodeId>,
        learners: BTreeSet<NodeId>,
    ) -> Result<(), SubmitError> {
        let g = self.groups.get_mut(&group).ok_or(SubmitError::NoGroup)?;
        if g.raft.role() != Role::Leader {
            return Err(SubmitError::NotLeader(g.raft.leader()));
        }
        g.change = Some((voters, learners));
        host.config(ConfigRequest::Read { group });
        Ok(())
    }

    /// The object store holds `group`'s entries up to `index`: Raft and the log store drop
    /// them (at most up to what was applied and persisted).
    pub fn purge(&mut self, host: &mut impl Host, group: GroupId, index: Index) {
        let Some(g) = self.groups.get_mut(&group) else {
            return;
        };
        g.raft.purge(index);
        let at = g.raft.first_index() - 1;
        if let Some(term) = g.raft.term_at(at) {
            self.store.purge(group, at, term);
        }
        self.pump(host);
    }

    /// Whether [`Node::close_windows`] has something to close.
    pub fn has_open_window(&self) -> bool {
        self.groups.values().any(|g| !g.window.recs.is_empty())
    }

    /// Closes every open window: one entry per group (the `txlog.window` timer).
    pub fn close_windows(&mut self, host: &mut impl Host) {
        self.ids.clear();
        self.ids.extend(
            self.groups
                .iter()
                .filter(|(_, g)| !g.window.recs.is_empty())
                .map(|(&id, _)| id),
        );
        for i in 0..self.ids.len() {
            self.close(host, self.ids[i]);
        }
        self.pump(host);
    }

    fn close(&mut self, host: &mut impl Host, group: GroupId) {
        let g = self.groups.get_mut(&group).expect("a group");
        let seq = g.window.seq;
        let (term, index) = (g.raft.term(), g.raft.last_index() + 1);
        let mut payload = Vec::new();
        let w = &g.window;
        let sealed = self.sealer.seal(
            group,
            term,
            index,
            w.recs.len(),
            |o| {
                let (db, s, l) = w.recs[o as usize];
                (db, &w.data[s..s + l])
            },
            &mut payload,
        );
        if let Err(e) = sealed {
            // A key revoked between submit and close: the window is not proposed.
            g.window.clear_for(seq + 1);
            host.dropped(group, seq, Dropped::Seal(e));
            return;
        }
        // Sealed into an exact reservation: the entry takes the buffer without a copy.
        let payload = Bytes::from(payload);
        match g.raft.propose_with(payload.len(), |t, i| {
            // The seal's key and associated data name (term, index): a mismatch would give an
            // entry nobody can open, so it is checked in release too; it costs a compare.
            assert_eq!((t, i), (term, index), "the seal names the entry");
            payload
        }) {
            Ok((t, i)) => {
                host.proposed(group, seq, t, i);
                let mut next = g.spare.pop().unwrap_or_default();
                next.clear_for(seq + 1);
                let w = std::mem::replace(&mut g.window, next);
                g.own.push_back((t, i, w));
            }
            Err(why) => {
                g.window.clear_for(seq + 1);
                host.dropped(group, seq, Dropped::Propose(why));
            }
        }
    }

    /// One tick of every group's clock and recoverer; starts a recovery after
    /// `recover_after_ticks` without a leader.
    pub fn tick(&mut self, host: &mut impl Host) {
        let me = self.id;
        let after = self.settings.recover_after_ticks;
        for (&group, g) in self.groups.iter_mut() {
            if g.stopped {
                continue;
            }
            g.raft.tick();
            if let Some(r) = g.recoverer.as_mut() {
                r.tick();
            }
            let voter = g.raft.membership().is_voter(me);
            if g.raft.without_leader() && voter {
                g.leaderless += 1;
            } else {
                g.leaderless = 0;
            }
            if g.leaderless >= after && g.recoverer.is_none() {
                g.leaderless = 0;
                host.config(ConfigRequest::Read { group });
            }
        }
        self.pump(host);
    }

    /// A batch from another node.
    pub fn receive(&mut self, host: &mut impl Host, batch: Batch) {
        for Envelope { group, msg } in batch {
            let Some(g) = self.groups.get_mut(&group) else {
                continue;
            };
            if g.stopped {
                continue;
            }
            if msg.body.is_for_recoverer() {
                if let Some(r) = g.recoverer.as_mut() {
                    r.step(msg);
                }
            } else {
                g.raft.step(msg);
            }
        }
        self.pump(host);
    }

    /// The config store's answer to a read: `record` at `version`. Starts a recovery of it,
    /// unless this node is not among the voters it names: a node left out by an earlier
    /// recovery keeps its old configuration and must not keep fencing the new one.
    pub fn config_read(
        &mut self,
        host: &mut impl Host,
        group: GroupId,
        record: ConfigRecord,
        version: Version,
    ) {
        let me = self.id;
        let (gather, retry) = (self.settings.gather_ticks, self.settings.retry_ticks);
        let make = self.settings.recoverer;
        if let Some(g) = self.groups.get_mut(&group) {
            // A running recovery goes by the record it began with: its CAS must fail if a rival has
            // replaced that one since.
            if g.recoverer.is_none() {
                g.version = Some(version);
                g.claimed = record.claimed;
            }
            if let Some((voters, learners)) = g.change.take()
                && let Err(why) = g.raft.change_membership(voters, learners)
            {
                host.change_refused(group, why);
            }
            if g.raft.without_leader() && g.recoverer.is_none() && record.quorum_set().contains(&me)
            {
                let r = make(me, record, gather, retry);
                g.recoverer = Some(if g.raft.fenced() { r.fenced() } else { r });
            }
        }
        self.pump(host);
    }

    /// The config store's answer to a CAS: `version` is the record's new version on success.
    pub fn cas_done(
        &mut self,
        host: &mut impl Host,
        group: GroupId,
        origin: CasOrigin,
        version: Option<Version>,
    ) {
        if let Some(g) = self.groups.get_mut(&group) {
            let ok = version.is_some();
            if ok {
                g.version = version;
                if let (CasOrigin::Recoverer, Some(r)) = (origin, &g.recoverer) {
                    g.claimed = r.epoch();
                }
            }
            match origin {
                CasOrigin::Leader(term) => g.raft.cas_done(term, ok),
                CasOrigin::Recoverer => {
                    if let Some(r) = g.recoverer.as_mut() {
                        r.cas_done(ok);
                    }
                }
            }
        }
        self.pump(host);
    }
}

/// Drops `g`'s open window if the term it was filled in has ended here: its records would
/// otherwise be proposed by a later term of this node, after a step-down that ended their
/// transactions, and above commits of the leaders between.
fn drop_stale_window(host: &mut impl Host, group: GroupId, g: &mut Group) {
    let w = &mut g.window;
    if w.recs.is_empty() || (g.raft.role() == Role::Leader && g.raft.term() == w.term) {
        return;
    }
    let seq = w.seq;
    w.clear_for(seq + 1);
    host.dropped(
        group,
        seq,
        Dropped::Propose(ProposeError::NotLeader(g.raft.leader())),
    );
}
