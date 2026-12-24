//! A node among others: the messages between the groups' members, a clock that a held-up process
//! cannot outrun, and the config records of the object store.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use pscale_logstore::OpenError;
use pscale_raft::{ConfigRecord, NodeId, Term};
use pscale_sim::{Clock, LogDisk};
use pscale_txlog::wire::{self, NotABatch};
use pscale_txlog::{Batch, ConfigClient, ConfigError, ConfigRequest, GroupId, Node};
use pscale_txn::{Branch, TxnError};
use tokio::sync::Notify;

use crate::carry::{ACROSS, Said};
use crate::disk::StagedDisk;
use crate::group::{Group, Hosts, State};
use crate::keys::Keys;
use crate::locked::Locked;
use crate::part::{Later, Pipe};
use crate::store::{GroupSettings, Settings, Store};

/// A tick of the log's clock.
const TICK: Duration = Duration::from_millis(10);
/// How far that clock may stay behind before nothing is served by it. The lease of a leader ends
/// 150 ms before another can be elected, and this comes out of that.
const LATE: Duration = Duration::from_millis(30);

/// The way to the other nodes.
pub trait Peers: Send + Sync {
    /// Sends `message` to `to`, which may be this node itself, or drops it: whoever needs an answer
    /// asks again. Never waits, and never calls the store back on the same thread.
    fn send(&self, to: NodeId, message: &[u8]);

    /// [`Peers::send`] of a message that nobody waits for: it may stay until something else goes
    /// there or [`Peers::push`] is called.
    fn send_later(&self, to: NodeId, message: &[u8]) {
        self.send(to, message);
    }

    /// Sends what stayed; called with every [`Store::tick`].
    fn push(&self) {}

    /// The same to the node that serves `group`, which this node has no voter of, or to all of its
    /// voters if that is not known.
    fn tell(&self, group: GroupId, message: &[u8]);

    /// [`Peers::tell`] as [`Peers::send_later`] does.
    fn tell_later(&self, group: GroupId, message: &[u8]) {
        self.tell(group, message);
    }

    /// The same to every other node.
    fn tell_all(&self, message: &[u8]);

    /// A pipe to the node `to`, or if that is not given to the one that serves `group`, which this
    /// node has no voter of; its other end is for [`Store::serve_part`]. None if it is not known or
    /// not reached.
    fn open(&self, to: Option<NodeId>, group: GroupId) -> Later<'_, Option<Box<dyn Pipe>>>;
}

/// This node among the others of its cluster.
pub struct Cluster {
    /// Its id.
    pub node: NodeId,
    /// How long the machine has run, by a clock that is never set and that goes on while the machine
    /// sleeps: leases are counted by it.
    pub uptime: Box<dyn Clock + Send + Sync>,
    /// The way to the others.
    pub peers: Arc<dyn Peers>,
}

pub(crate) struct Member {
    pub(crate) node: NodeId,
    pub(crate) uptime: Box<dyn Clock + Send + Sync>,
    pub(crate) peers: Arc<dyn Peers>,
    /// The groups' first voters, for the config records nobody has written yet.
    voters: Vec<(GroupId, Vec<NodeId>)>,
    /// The config store was asked for something.
    pub(crate) asked: Notify,
    /// After so many ticks at once every lease is over, and more change nothing.
    enough: u64,
}

impl Member {
    pub(crate) fn send(&self, out: &[(NodeId, Batch)]) {
        let mut bytes = Vec::new();
        for (to, batch) in out {
            wire::encode(batch, &mut bytes);
            self.peers.send(*to, &bytes);
        }
    }

    /// Whether the leases may have run out unnoticed.
    pub(crate) fn is_late(&self, s: &State) -> bool {
        self.uptime.now().since(s.ticked) >= LATE
    }

    /// Ticks as often as time has passed.
    pub(crate) fn catch_up(&self, s: &mut State) {
        let passed = self.uptime.now().since(s.ticked);
        let ticks = (passed.as_nanos() / TICK.as_nanos()) as u64;
        s.ticked = s.ticked + TICK * u32::try_from(ticks).unwrap_or(u32::MAX);
        for _ in 0..ticks.min(self.enough) {
            s.call(|node, host| node.tick(host));
        }
    }
}

impl Store {
    /// Opens this node's `groups` in `disk`, each with voters on other nodes too. None serves yet:
    /// [`Store::tick`] and [`Store::receive`] let them elect their leaders. Answers the first group;
    /// [`Store::group`] has the others.
    ///
    /// # Panics
    ///
    /// Without a group.
    pub fn join(
        disk: impl LogDisk + Send + 'static,
        keys: Keys,
        clock: impl Clock + Send + Sync + 'static,
        settings: Settings,
        groups: Vec<GroupSettings>,
        cluster: Cluster,
    ) -> Result<Self, OpenError> {
        assert!(!groups.is_empty(), "a node with no group");
        let member = Member {
            node: cluster.node,
            uptime: cluster.uptime,
            peers: cluster.peers,
            voters: groups.iter().map(|g| (g.id, g.voters.clone())).collect(),
            asked: Notify::new(),
            enough: settings.log.raft.election_ticks,
        };
        Self::of(disk, keys, clock, settings, groups, Some(member))
    }

    /// Which group this is.
    pub fn group_id(&self) -> GroupId {
        self.all.ids[self.at]
    }

    /// The group `id` of this node.
    pub fn group(&self, id: GroupId) -> Option<Store> {
        let at = self.lock().groups.iter().position(|g| g.id == id)?;
        Some(Store {
            all: self.all.clone(),
            at,
            term: None,
        })
    }

    /// The term this node serves the group in, and the group for that term alone: once it is over no
    /// transaction begins there, not even if this node leads again. What a process counts or keeps of
    /// the group's data holds no longer than that, since another leader may change it. None if
    /// this node does not serve.
    pub fn in_this_term(&self) -> Option<(Term, Store)> {
        let mut g = self.lock();
        self.turn(&mut g, |_| ()).ok()?;
        let term = g.groups[self.at].serving?;
        drop(g);
        let mut bound = self.clone();
        bound.term = Some(term);
        Some((term, bound))
    }

    /// Who leads the group, as far as this node knows.
    pub fn leader(&self) -> Option<NodeId> {
        let g = self.lock();
        g.node.raft(g.groups[self.at].id)?.leader()
    }

    /// Whether the group's leader is this node, though it may not serve yet or not for the moment.
    pub fn leads(&self) -> bool {
        let me = self.all.member.as_ref().map(|m| m.node);
        me.is_none() || self.leader() == me
    }

    /// Whether the term that this is for is over, so that this node will not serve in it again. Not so
    /// while the node leads and only does not serve for the moment.
    pub fn is_over(&self) -> bool {
        let g = self.lock();
        let serving = g.groups[self.at].serving;
        let stopped = g.stopped;
        drop(g);
        stopped || !self.leads() || serving.is_some() && serving != self.term
    }

    /// Whether this node serves the group now, and still in the term that this is for, if it is for
    /// one.
    pub fn serves(&self) -> bool {
        let this = |g: &Group| self.term.is_none() || self.term == g.serving;
        // Nearly always seen beside others who read.
        if let Ok(s) = self.all.state.read() {
            let late = self.all.member.as_ref().is_some_and(|m| m.is_late(&s));
            let g = &s.groups[self.at];
            if !s.stopped && !late && g.replica.shared().is_some() {
                return this(g);
            }
        }
        let mut s = self.lock();
        self.turn(&mut s, |_| ()).is_ok() && this(&s.groups[self.at])
    }

    /// A message that node `from` sent with [`Peers::send`], for any group. Writes what follows from
    /// it to the disk before it returns, unless another thread is doing so.
    pub fn receive(&self, from: NodeId, message: Bytes) -> Result<(), NotABatch> {
        let Some(member) = &self.all.member else {
            return Ok(());
        };
        if let Some((&ACROSS, said)) = message.split_first() {
            let said = Said::decode(said).ok_or(NotABatch)?;
            self.hear(member, &said);
            return Ok(());
        }
        let batch = wire::decode(from, member.node, message)?;
        let mut g = self.lock();
        if g.stopped {
            return Ok(());
        }
        self.all.clock.tell_all(&mut g.groups);
        // First, or a word of the leader would count from before it came.
        member.catch_up(&mut g);
        self.call(g, |node, host| node.receive(host, batch));
        Ok(())
    }

    /// The same that came another way.
    pub(crate) fn heard(&self, m: pscale_txn::Message) {
        if let Some(member) = &self.all.member {
            self.hear(member, &Said::Commit(m));
        }
    }

    /// Takes a word of another group's leader.
    fn hear(&self, member: &Member, said: &Said) {
        let mut g = self.lock();
        if g.stopped {
            return;
        }
        self.all.clock.tell_all(&mut g.groups);
        member.catch_up(&mut g);
        g.hear(said);
        g.carry();
        self.write(g).rest();
    }

    /// So many writes that nobody waits for are done in the part `b` here: its prepare may have been
    /// asked for already.
    pub(crate) fn arrived(&self, b: Branch, writes: u64, failed: Option<TxnError>) {
        let mut g = self.lock();
        if g.stopped {
            return;
        }
        self.keep_time(&mut g);
        self.all.clock.tell_all(&mut g.groups);
        g.of(self.at, |r, node, host| {
            r.arrived(b, writes, failed, node, host)
        });
        g.settle(self.at);
        g.carry();
        drop(self.write(g));
    }

    /// A call on the node, whose writes go to the disk before it returns unless another thread is
    /// writing: that one takes them along.
    pub(crate) fn call(
        &self,
        mut g: Locked<'_>,
        f: impl FnOnce(&mut Node<StagedDisk, Keys>, &mut Hosts<'_>),
    ) {
        if g.stopped {
            return;
        }
        g.call(f);
        self.write(g).rest();
    }

    pub(crate) fn write<'a>(&'a self, g: Locked<'a>) -> Locked<'a> {
        // What a transaction of another group logs here no session waits to write.
        if (g.io.sync || g.node.has_open_window()) && !g.flushing {
            return self.flush(g, None);
        }
        g
    }

    /// Reads and writes the groups' config records on the object store when a group has lost its
    /// quorum (OQ-50). The runtime runs it beside [`Store::tick`] for as long as the node runs;
    /// without it such a group waits for its quorum. It makes no request before. A request that fails
    /// is told to `failed`, and made again when the group asks again.
    pub async fn keep_config(&self, mut client: ConfigClient, mut failed: impl FnMut(ConfigError)) {
        let Some(member) = &self.all.member else {
            return;
        };
        loop {
            let asks = std::mem::take(&mut self.lock().io.asks);
            if asks.is_empty() {
                member.asked.notified().await;
            }
            for ask in asks {
                // One that fails is as good as lost: a node that sees no leader asks again, and a
                // recovery without an answer gives up.
                if let Err(e) = self.answer(member, &mut client, ask).await {
                    failed(e);
                }
            }
        }
    }

    async fn answer(
        &self,
        member: &Member,
        client: &mut ConfigClient,
        ask: ConfigRequest,
    ) -> Result<(), ConfigError> {
        match ask {
            ConfigRequest::Read { group } => {
                let found = match client.read(group).await? {
                    Some(found) => Some(found),
                    None => {
                        // Nothing has changed since the group was made.
                        let first = member.voters.iter().find(|(id, _)| *id == group);
                        let record = ConfigRecord {
                            voters: first.iter().flat_map(|(_, v)| v).copied().collect(),
                            ..ConfigRecord::default()
                        };
                        client.make(group, record).await?
                    }
                };
                if let Some((record, version)) = found {
                    self.call(self.lock(), |node, host| {
                        node.config_read(host, group, record, version)
                    });
                }
            }
            ConfigRequest::Cas {
                group,
                origin,
                expected,
                record,
            } => {
                let r = client.cas(group, expected, &record).await;
                let version = r.as_ref().ok().cloned().flatten();
                self.call(self.lock(), |node, host| {
                    node.cas_done(host, group, origin, version)
                });
                r?;
            }
        }
        Ok(())
    }
}
