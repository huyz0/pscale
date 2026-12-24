//! The membership: what a configuration entry changes once it is in the log, and its record.

use super::*;

impl Raft {
    pub(super) fn apply_conf(&mut self, index: Index, m: Membership) {
        self.membership = m;
        self.conf_index = index;
        self.hs_dirty = true;
        if self.role != Role::Leader {
            return;
        }
        let next = self.log.last() + 1;
        let nodes = self.membership.nodes();
        self.progress.retain(|n, _| nodes.contains(n));
        for n in nodes {
            if n != self.cfg.id && !self.progress.contains_key(&n) {
                self.progress.insert(n, Progress::new(next));
                // Asked at once what it holds: no proposal may follow for a while.
                self.send_append(n, true);
            }
        }
        if let Some((t, _, _)) = self.transfer
            && !self.membership.is_voter(t)
        {
            self.transfer = None;
        }
        if self.membership.is_joint() {
            self.leave_joint();
        } else if !self.membership.is_voter(self.cfg.id) {
            self.become_follower(self.term, None);
        }
    }

    /// Starts leaving joint: the record names the new set first (OQ-50). Any leader of a
    /// joint configuration with no config entry in flight does this, so a refused CAS or a
    /// leader lost in the joint window never leaves the group joint.
    pub(super) fn leave_joint(&mut self) {
        let target = Membership {
            voters: self.membership.voters.clone(),
            outgoing: BTreeSet::new(),
            learners: self.membership.learners.clone(),
        };
        self.out_cas = Some(self.record_for(&target));
        self.conf_step = Some((ConfStep::Leave, target));
    }

    pub(super) fn record_for(&self, m: &Membership) -> ConfigRecord {
        ConfigRecord {
            epoch: self.epoch,
            // Of the recoveries only the record knows: whoever writes this one keeps its claim.
            claimed: 0,
            seq: 0,
            voters: m.voters.clone(),
            outgoing: m.outgoing.clone(),
            learners: m.learners.clone(),
            term: self.term,
        }
    }
}
