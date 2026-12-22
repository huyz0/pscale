//! Prepares and outcomes of transactions over several groups on the group's log (decision
//! OQ-65): submitting them on the leader, applying them on every node.

use pscale_raft::Index;
use pscale_sim::LogDisk;
use pscale_txlog::{Applied, Ciphers, Host, Node};

use super::{Deferring, Replica, db_of};
use crate::{Branch, Outcome, Prepare, RecordError, TxnError, TxnId, TxnParts};

impl Replica {
    /// The name of `id`, a transaction of this leader's; none while it does not lead.
    pub fn branch(&self, id: TxnId) -> Option<Branch> {
        self.leading.map(|term| Branch {
            group: self.group,
            term,
            id,
        })
    }

    /// Prepares `id` in the group's log on `node`. True: the record is on its way, and `id` is
    /// in [`Replica::take_prepared`] once it is durable, in [`Replica::take_failed`] if it never
    /// will be, or in [`Replica::take_unknown`]. False: the transaction had failed and is rolled
    /// back, as after any error.
    ///
    /// # Panics
    ///
    /// If it neither wrote nor locked a key, or one that does not begin with an 8-byte database
    /// id other than 0.
    pub fn prepare<D: LogDisk, C: Ciphers, H: Host>(
        &mut self,
        id: TxnId,
        parts: TxnParts,
        node: &mut Node<D, C>,
        host: &mut H,
    ) -> Result<bool, TxnError> {
        if !self.serves() {
            let _ = self.engine.rollback(id);
            return Err(TxnError::NoSuchTxn);
        }
        let mut host = Deferring {
            inner: host,
            events: Vec::new(),
        };
        let (group, scratch, mut at) = (self.group, &mut self.scratch, None);
        let ts = self.engine.prepare(id, parts, |p| {
            scratch.clear();
            p.encode_into(scratch);
            at = node
                .submit(&mut host, group, db_of(first_key(p)), scratch)
                .ok();
        })?;
        let events = host.events;
        if ts.is_some() {
            let Some((window, ordinal)) = at else {
                self.engine.abort_committing(id);
                self.replay_events(events);
                return Err(TxnError::SerializationFailure);
            };
            self.enlist(window, ordinal, id);
        }
        self.replay_events(events);
        Ok(ts.is_some())
    }

    /// Logs an outcome that is decided. The id returned is told like a prepare's. None if this
    /// node does not serve or the log refused it: to be tried again. [`Outcome::keep_from`] is
    /// set here: the oldest outcome still kept, or else what this node applies next, since one
    /// may be on its way.
    pub fn log_outcome<D: LogDisk, C: Ciphers, H: Host>(
        &mut self,
        mut o: Outcome,
        node: &mut Node<D, C>,
        host: &mut H,
    ) -> Option<TxnId> {
        if !self.serves() {
            return None;
        }
        let kept = self.engine.kept_outcomes().next().map(|(i, _)| i);
        o.keep_from = kept.unwrap_or(node.applied(self.group)? + 1);
        self.scratch.clear();
        o.encode_into(&mut self.scratch);
        self.submit_record(node, host)
    }

    /// [`crate::Engine::kept_outcomes`], leader or follower.
    pub fn kept_outcomes(&self) -> impl Iterator<Item = (Index, &Outcome)> {
        self.engine.kept_outcomes()
    }

    /// Prepares and outcomes of this leader that the log has now, applied, in log order, with
    /// their log indexes. [`Replica::pursue`] takes them itself.
    pub fn take_prepared(&mut self) -> Vec<(TxnId, Index)> {
        std::mem::take(&mut self.prepared)
    }

    /// A committed outcome.
    pub(super) fn apply_outcome(
        &mut self,
        a: &Applied<'_>,
        own: Option<TxnId>,
    ) -> Result<(), RecordError> {
        let o = Outcome::decode(a.data).ok_or(RecordError::Malformed)?;
        self.engine.resolve(o, a.index)?;
        let own = own.filter(|id| self.records.remove(id));
        self.prepared.extend(own.map(|id| (id, a.index)));
        Ok(())
    }

    /// A committed prepare.
    pub(super) fn apply_prepare(
        &mut self,
        a: &Applied<'_>,
        own: Option<TxnId>,
    ) -> Result<(), RecordError> {
        if let Some(id) = own {
            self.engine.on_prepared(id, a.index);
            self.prepared.push((id, a.index));
            return Ok(());
        }
        let p = Prepare::decode(a.data).ok_or(RecordError::Malformed)?;
        self.engine.replay_prepare(p, a.index);
        Ok(())
    }
}

/// A key that says whose the record is.
pub(super) fn first_key(p: &Prepare) -> &[u8] {
    let written = p.writes.first().map(|(k, _)| k);
    let locked = p.locks.first().map(|(k, _)| k);
    written.or(locked).expect("it wrote or locked something")
}
