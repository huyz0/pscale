//! A log that begins past its first entry: a member that lacks what the leader has dropped begins its
//! log where the leader's does.

use super::*;

impl Raft {
    /// Where this log begins.
    pub(super) fn base(&self) -> Base {
        let index = self.log.first() - 1;
        Base {
            index,
            term: self.log.term(index).expect("the base's term is kept"),
            membership: self.membership.clone(),
            conf_index: self.conf_index,
        }
    }

    /// Has `to`, which lacks entries that this log no longer holds, begin where this log does.
    pub(super) fn send_reset(&mut self, to: NodeId) {
        let (base, ctx) = (self.base(), self.ctx);
        let pr = self.progress.get_mut(&to).expect("a peer");
        pr.next = base.index + 1;
        pr.probing = true;
        pr.probe_sent = true;
        pr.inflight.clear();
        self.out_behind.insert(to);
        self.send(to, Body::Reset { base, ctx });
    }

    /// The leader dropped the entries this log lacks. One that holds the entry at `base` goes on
    /// from it.
    pub(super) fn handle_reset(&mut self, from: NodeId, base: Base, ctx: u64) {
        let index = base.index.max(self.commit);
        self.begin_at(base);
        self.send_persisted(
            from,
            Body::AppendResp {
                reject: false,
                index,
                ctx,
            },
        );
    }

    /// Makes the log hold `base`, whose entry is committed: drops all of it unless it does.
    pub(super) fn begin_at(&mut self, base: Base) {
        let Base { index, term, .. } = base;
        if index <= self.commit {
            return;
        }
        if self.log.term(index) == Some(term) {
            self.advance_commit(index);
            return;
        }
        // Nothing in it is committed after `base`: the entry there would be the same.
        self.log = RaftLog::new(index, term);
        (self.commit, self.applied) = (index, index);
        (self.membership, self.conf_index) = (base.membership, base.conf_index);
        self.hs_dirty = true;
        self.out_reset = Some((index, term));
    }
}
