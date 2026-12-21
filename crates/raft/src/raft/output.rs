//! What a voter hands its driver: the `Ready` batch, persistence acks and outgoing messages.

use super::*;

impl Raft {
    /// Whether [`Raft::ready`] has anything.
    pub fn has_ready(&self) -> bool {
        self.hs_dirty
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
        let entries = self.log.take_unhanded();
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
        let committed = if self.applied < self.commit {
            let c = self.log.slice(self.applied + 1, self.commit, usize::MAX);
            self.applied = self.commit;
            c
        } else {
            Vec::new()
        };
        Ready {
            hard_state,
            truncate_after,
            entries,
            messages: std::mem::take(&mut self.out_msgs),
            persisted_messages: std::mem::take(&mut self.out_persisted),
            committed,
            cas: self.out_cas.take(),
            reads: std::mem::take(&mut self.out_reads),
            failed_reads: std::mem::take(&mut self.out_failed),
            behind: std::mem::take(&mut self.out_behind).into_iter().collect(),
        }
    }

    /// Entries up to (`term`, `index`) are durable here.
    pub fn persisted(&mut self, term: Term, index: Index) {
        if index <= self.log.stable || index > self.log.handed || self.log.term(index) != Some(term)
        {
            return;
        }
        self.log.stable = index;
        if self.role == Role::Leader {
            self.maybe_commit();
            self.process_reads();
        }
    }

    /// Drops entries up to `index` (at most the applied index): the object store holds them.
    pub fn purge(&mut self, index: Index) {
        self.log.purge(index.min(self.applied).min(self.log.stable));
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
