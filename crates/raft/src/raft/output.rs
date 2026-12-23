//! What a voter hands its driver: the `Ready` batch, persistence acks and outgoing messages.

use super::*;

/// The most elements a recycled buffer keeps room for.
const RECYCLE_CAP: usize = 256;

impl Raft {
    /// Whether [`Raft::ready`] has anything.
    pub fn has_ready(&self) -> bool {
        self.hs_dirty
            || self.commit_dirty
            || self.out_reset.is_some()
            || self.log.truncated.is_some()
            || self.log.handed < self.log.last()
            || !self.out_msgs.is_empty()
            || !self.out_persisted.is_empty()
            || self.applied < self.commit
            || self.out_cas.is_some()
            || !self.out_reads.is_empty()
            || !self.out_failed.is_empty()
            || !self.out_behind.is_empty()
            || self.pending_report.is_some()
    }

    /// Takes what the caller must do now (see [`Ready`]).
    pub fn ready(&mut self) -> Ready {
        self.append_cache = None;
        let truncate_after = self.log.truncated.take();
        let mut spare = std::mem::take(&mut self.spare);
        let mut entries = std::mem::take(&mut spare.entries);
        self.log.take_unhanded(&mut entries);
        if let Some(to) = self.pending_report.take() {
            let last_index = self.log.handed;
            let body = Body::Report {
                epoch: self.promised,
                last_term: self.log.term(last_index).unwrap_or(0),
                last_index,
                commit: self.commit.min(last_index),
            };
            self.send_persisted(to, body);
        }
        let hard_state = if self.hs_dirty {
            self.hs_dirty = false;
            Some(self.hard_state())
        } else {
            None
        };
        let commit = (self.commit_dirty && hard_state.is_none()).then_some(self.commit);
        self.commit_dirty = false;
        let mut committed = std::mem::take(&mut spare.committed);
        if self.applied < self.commit {
            self.log
                .slice_into(self.applied + 1, self.commit, usize::MAX, &mut committed);
            self.applied = self.commit;
        }
        Ready {
            hard_state,
            commit,
            reset: self.out_reset.take(),
            truncate_after,
            entries,
            messages: std::mem::replace(&mut self.out_msgs, spare.messages),
            persisted_messages: std::mem::replace(
                &mut self.out_persisted,
                spare.persisted_messages,
            ),
            committed,
            cas: self.out_cas.take(),
            reads: std::mem::replace(&mut self.out_reads, spare.reads),
            failed_reads: std::mem::replace(&mut self.out_failed, spare.failed_reads),
            behind: std::mem::take(&mut self.out_behind).into_iter().collect(),
        }
    }

    /// Hands back a [`Ready`] the caller is done with, so that the next one reuses its
    /// buffers instead of allocating. Optional.
    pub fn recycle(&mut self, mut rd: Ready) {
        // A catch-up ready can be large; its buffers are not kept past a cap.
        fn keep<T>(v: &mut Vec<T>) {
            v.clear();
            if v.capacity() > RECYCLE_CAP {
                *v = Vec::new();
            }
        }
        keep(&mut rd.entries);
        keep(&mut rd.messages);
        keep(&mut rd.persisted_messages);
        keep(&mut rd.committed);
        rd.entries.clear();
        rd.messages.clear();
        rd.persisted_messages.clear();
        rd.committed.clear();
        rd.reads.clear();
        rd.failed_reads.clear();
        rd.behind.clear();
        rd.hard_state = None;
        rd.commit = None;
        rd.cas = None;
        rd.reset = None;
        rd.truncate_after = None;
        self.spare = rd;
    }

    /// Entries up to (`term`, `index`) are durable here.
    pub fn persisted(&mut self, term: Term, index: Index) {
        if index <= self.log.stable || index > self.log.handed || self.log.term(index) != Some(term)
        {
            return;
        }
        self.log.stable = index;
        // The leader's own copy counts towards commit; reads and the lease count only the
        // followers' acknowledged heartbeats, which persisting does not change.
        if self.role == Role::Leader && index > self.commit {
            self.maybe_commit();
        }
    }

    /// Drops entries up to `index` (at most the applied index): the object store holds them.
    pub fn purge(&mut self, index: Index) {
        self.log.purge(index.min(self.applied).min(self.log.stable));
    }

    /// Tells `to` to campaign now. Its vote request bypasses the voters' leases whenever it
    /// arrives, so this leader holds no lease for the rest of its term.
    pub(super) fn send_timeout_now(&mut self, to: NodeId) {
        self.lease_void = true;
        self.send(to, Body::TimeoutNow);
    }

    pub(super) fn send(&mut self, to: NodeId, body: Body) {
        let m = Message {
            from: self.cfg.id,
            to,
            term: self.term,
            epoch: self.epoch,
            body,
        };
        self.out_msgs.push(m);
    }

    pub(super) fn send_term(&mut self, to: NodeId, term: Term, body: Body) {
        let m = Message {
            from: self.cfg.id,
            to,
            term,
            epoch: self.epoch,
            body,
        };
        self.out_msgs.push(m);
    }

    pub(super) fn send_persisted(&mut self, to: NodeId, body: Body) {
        let m = Message {
            from: self.cfg.id,
            to,
            term: self.term,
            epoch: self.epoch,
            body,
        };
        self.out_persisted.push(m);
    }
}
