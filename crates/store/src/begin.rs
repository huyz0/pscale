//! How transactions begin, a session's and the parts of one from another group.

use std::sync::Arc;
use std::time::Duration;

use pscale_sim::{Clock, SimTime};
use pscale_txlog::GroupId;
use pscale_txn::{BeginOptions, Branch, Engine, Isolation, Stake, TxnError, TxnId, TxnName};
use tokio::time::sleep;

use crate::StoreError;
use crate::limits::Limits;
use crate::part::{Across, Pipe};
use crate::store::Store;
use crate::txn::Txn;
use crate::waiter::Waiter;

/// How long a transaction waits for a node that serves a group it is to begin in. A lost leader is
/// replaced within this time.
const LEADERLESS: Duration = Duration::from_secs(5);
/// Before the second look for one; then twice as long each time, up to [`SELDOM`].
const AGAIN: Duration = Duration::from_millis(5);
const SELDOM: Duration = Duration::from_millis(100);
/// How long after another session's last transaction a session is the only one at work.
const ALONE_AFTER: Duration = Duration::from_secs(1);

/// Who waits for a node to serve a group.
pub(crate) struct Patience<'a> {
    uptime: &'a (dyn Clock + Send + Sync),
    since: SimTime,
    pause: Duration,
}

impl Patience<'_> {
    /// Waits for the next look, unless there was time enough.
    pub(crate) async fn lasts(&mut self) -> bool {
        if self.uptime.now().since(self.since) >= LEADERLESS {
            return false;
        }
        sleep(self.pause).await;
        self.pause = SELDOM.min(self.pause * 2);
        true
    }
}

/// Where the part of a transaction in another group is to be.
pub(crate) enum Way {
    /// This node serves the group.
    Here(Store),
    /// Another does, at the other end.
    There(Box<dyn Pipe>),
}

/// What a transaction that began is known by.
struct Begun {
    txn: Txn,
    /// Of a spread database.
    named: Option<(TxnName, Branch)>,
}

impl Store {
    /// Starts a transaction whose waits end after `limits`. One of a spread database
    /// ([`BeginOptions::spread`]) can have parts in other groups ([`Txn::at`]).
    pub fn begin(&self, opts: BeginOptions, limits: Limits) -> Result<Txn, StoreError> {
        Ok(self.begin_and(opts, limits, |_, _| ())?.0)
    }

    /// [`begin`](Self::begin), and `first` with it in the same turn.
    pub(crate) fn begin_and<R>(
        &self,
        opts: BeginOptions,
        limits: Limits,
        first: impl FnOnce(&mut Engine, TxnId) -> R,
    ) -> Result<(Txn, R), StoreError> {
        let (mut begun, r) = self.begin_as(None, opts, limits, first)?;
        if let (Some(db), Some((name, home))) = (opts.spread, begun.named) {
            let across = Across::new((db, name, home), opts, limits);
            begun.txn.across = Some(across);
        }
        Ok((begun.txn, r))
    }

    /// Begins the part here of the transaction `name`, whose session began in another group.
    pub(crate) fn begin_part(
        &self,
        name: TxnName,
        opts: BeginOptions,
        limits: Limits,
    ) -> Result<(Txn, Branch), StoreError> {
        let (begun, ()) = self.begin_as(Some(name), opts, limits, |_, _| ())?;
        let (_, branch) = begun.named.ok_or(StoreError::NotServing)?;
        Ok((begun.txn, branch))
    }

    fn begin_as<R>(
        &self,
        name: Option<TxnName>,
        opts: BeginOptions,
        limits: Limits,
        first: impl FnOnce(&mut Engine, TxnId) -> R,
    ) -> Result<(Begun, R), StoreError> {
        let waiter = Arc::<Waiter>::default();
        // A READ ONLY one of a spread database is as if at its snapshot.
        let free = opts.spread.is_some() && opts.read_only;
        let tracked = opts.isolation == Isolation::Serializable && !free;
        let mut g = self.lock();
        self.keep_time(&mut g);
        if self.term.is_some() && self.term != g.groups[self.at].serving {
            return Err(StoreError::NotServing);
        }
        let (id, named, r) = if opts.spread.is_some() {
            // Refused where the store does not serve.
            self.turn(&mut g, |_| ())?;
            let name = name.unwrap_or_else(|| {
                g.named += 1;
                TxnName {
                    node: self.all.member.as_ref().map_or(0, |m| m.node),
                    start: self.all.start,
                    number: g.named,
                }
            });
            let part = g.groups[self.at].replica.begin_part(name, opts);
            let (id, branch) = part.ok_or(StoreError::NotServing)?;
            let r = self.turn(&mut g, |e| first(e, id))?;
            (id, Some((name, branch)), r)
        } else {
            let (id, r) = self.turn(&mut g, |e| {
                let id = e.begin(opts);
                (id, first(e, id))
            })?;
            (id, None, r)
        };
        if limits.session.is_none() || limits.session != g.session {
            g.session = limits.session;
            g.shared_until = self.all.clock.now() + ALONE_AFTER;
        }
        g.groups[self.at].sessions.insert(id, Arc::clone(&waiter));
        let txn = Txn::new(self.clone(), id, waiter, limits, tracked);
        Ok((Begun { txn, named }, r))
    }

    /// Whether the part `branch` here wrote or locked anything.
    pub(crate) fn takes_part(&self, branch: &Branch) -> Result<Stake, StoreError> {
        let mut g = self.lock();
        self.turn(&mut g, |_| ())?;
        let r: Result<Stake, TxnError> = g.groups[self.at].replica.takes_part(branch);
        Ok(r?)
    }

    /// The way to `group`, once a node serves it: a group that has just begun, or lost its leader, is
    /// soon to have one. None if none does for [`LEADERLESS`].
    pub(crate) async fn way_to(&self, group: GroupId) -> Option<Way> {
        let mut patience = self.patience();
        loop {
            if let Some(here) = self.group(group).filter(Store::serves) {
                return Some(Way::Here(here));
            }
            if let Some(pipe) = self.pipe_to(group).await {
                return Some(Way::There(pipe));
            }
            // Without peers, nobody else ever will.
            if !patience.as_mut()?.lasts().await {
                return None;
            }
        }
    }

    /// Waits while this node leads the group and does not serve it: others know a new leader before it
    /// has the first entry of its term.
    pub(crate) async fn settles(&self) {
        let mut patience = self.patience();
        while !self.serves() && self.leads() {
            let Some(p) = &mut patience else { return };
            if !p.lasts().await {
                return;
            }
        }
    }

    pub(crate) fn patience(&self) -> Option<Patience<'_>> {
        let uptime = &*self.all.member.as_ref()?.uptime;
        Some(Patience {
            uptime,
            since: uptime.now(),
            pause: AGAIN,
        })
    }

    /// A pipe to the node that serves `group`, if this one can tell which does and it is another.
    async fn pipe_to(&self, group: GroupId) -> Option<Box<dyn Pipe>> {
        let member = self.all.member.as_ref()?;
        let leader = self.group(group).map(|g| g.leader());
        let to = match leader {
            // It leads and does not serve yet, or nobody leads.
            Some(l) => Some(l.filter(|n| *n != member.node)?),
            None => None,
        };
        member.peers.open(to, group).await
    }
}
