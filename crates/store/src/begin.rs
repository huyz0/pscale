//! How transactions begin, a session's and the parts of one from another group.

use std::sync::Arc;
use std::time::Duration;

use pscale_txlog::GroupId;
use pscale_txn::{BeginOptions, Branch, Engine, Isolation, TxnError, TxnId, TxnName};

use crate::StoreError;
use crate::part::{Across, Pipe};
use crate::store::Store;
use crate::txn::{Limits, Txn};
use crate::waiter::Waiter;

/// How long after another session's last transaction a session is the only one at work.
const ALONE_AFTER: Duration = Duration::from_secs(1);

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
        let (mut begun, ()) = self.begin_as(Some(name), opts, limits, |_, _| ())?;
        let (_, branch) = begun.named.ok_or(StoreError::NotServing)?;
        begun.txn.is_part = true;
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
        let tracked = opts.isolation == Isolation::Serializable;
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
    pub(crate) fn takes_part(&self, branch: &Branch) -> Result<bool, StoreError> {
        let mut g = self.lock();
        self.turn(&mut g, |_| ())?;
        let r: Result<bool, TxnError> = g.groups[self.at].replica.takes_part(branch);
        Ok(r?)
    }

    /// A pipe to the node that serves `group`, which this one does not.
    pub(crate) async fn pipe_to(&self, group: GroupId) -> Option<Box<dyn Pipe>> {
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
