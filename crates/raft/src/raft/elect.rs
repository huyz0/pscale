//! Time and elections (model: Elect).

use super::*;

impl Raft {
    // ---- time -------------------------------------------------------------------------

    pub(super) fn randomize_timeout(&mut self) {
        let e = self.cfg.election_ticks;
        self.timeout = e + self.rng.below(e);
    }

    /// One tick of the caller's clock.
    pub fn tick(&mut self) {
        self.now += 1;
        if self.role == Role::Leader {
            self.heartbeat_elapsed += 1;
            self.election_elapsed += 1;
            if self.election_elapsed >= self.cfg.election_ticks {
                self.election_elapsed = 0;
                if self.cfg.check_quorum {
                    let me = self.cfg.id;
                    let progress = &self.progress;
                    let ok = self
                        .membership
                        .is_quorum(|n| n == me || progress.get(&n).is_some_and(|p| p.active));
                    for p in self.progress.values_mut() {
                        p.was_active = std::mem::take(&mut p.active);
                    }
                    if !ok {
                        self.become_follower(self.term, None);
                        return;
                    }
                }
                if let Some((_, started, _)) = self.transfer
                    && self.now - started >= self.cfg.election_ticks
                {
                    self.transfer = None;
                }
            }
            if self.heartbeat_elapsed >= self.cfg.heartbeat_ticks {
                self.heartbeat_elapsed = 0;
                self.broadcast_heartbeat();
            }
            self.tell_commit();
            self.process_reads();
        } else {
            self.election_elapsed += 1;
            if self.promotable() && self.election_elapsed >= self.timeout {
                self.election_elapsed = 0;
                self.campaign(self.cfg.pre_vote, false);
            }
        }
    }

    // ---- elections (model: Elect) -----------------------------------------------------

    pub(super) fn other_voters(&self) -> Vec<NodeId> {
        let me = self.cfg.id;
        let mut v: Vec<NodeId> = self.membership.voters.iter().copied().collect();
        for &o in &self.membership.outgoing {
            if !v.contains(&o) {
                v.push(o);
            }
        }
        v.retain(|&n| n != me);
        v
    }

    pub(super) fn campaign(&mut self, pre: bool, transfer: bool) {
        self.votes.clear();
        self.votes.insert(self.cfg.id, true);
        self.leader = None;
        self.randomize_timeout();
        let (last_term, last_index) = (self.log.last_term(), self.log.last());
        if pre {
            self.role = Role::PreCandidate;
            let t = self.term + 1;
            for n in self.other_voters() {
                self.send_term(
                    n,
                    t,
                    Body::PreVote {
                        last_term,
                        last_index,
                    },
                );
            }
        } else {
            self.role = Role::Candidate;
            self.term += 1;
            self.vote = Some(self.cfg.id);
            self.hs_dirty = true;
            for n in self.other_voters() {
                // Sent once the vote for itself is durable.
                self.send_persisted(
                    n,
                    Body::Vote {
                        last_term,
                        last_index,
                        transfer,
                    },
                );
            }
        }
        self.tally();
    }

    pub(super) fn tally(&mut self) {
        let votes = &self.votes;
        if self.membership.is_quorum(|n| votes.get(&n) == Some(&true)) {
            if self.role == Role::PreCandidate {
                self.campaign(false, false);
            } else {
                self.become_leader();
            }
        } else if self.membership.is_quorum(|n| votes.get(&n) == Some(&false)) {
            self.become_follower(self.term, None);
        }
    }

    pub(super) fn become_follower(&mut self, term: Term, leader: Option<NodeId>) {
        if term > self.term {
            self.term = term;
            self.vote = None;
            self.hs_dirty = true;
        }
        if self.role == Role::Leader {
            self.out_failed
                .extend(self.reads_pending.drain(..).map(|r| r.id));
            self.out_failed.append(&mut self.reads_waiting_commit);
            self.lease_until = 0;
        }
        self.role = Role::Follower;
        self.leader = leader;
        self.election_elapsed = 0;
        self.transfer = None;
        self.conf_step = None;
        self.progress.clear();
        self.randomize_timeout();
    }

    pub(super) fn become_leader(&mut self) {
        self.role = Role::Leader;
        self.leader = Some(self.cfg.id);
        self.transfer = None;
        self.conf_step = None;
        self.released = 0;
        self.lease_until = 0;
        self.lease_void = false;
        self.heartbeat_elapsed = 0;
        self.election_elapsed = 0;
        self.ctx_sent.clear();
        let next = self.log.last() + 1;
        self.progress = self
            .membership
            .nodes()
            .into_iter()
            .filter(|&n| n != self.cfg.id)
            .map(|n| (n, Progress::new(next)))
            .collect();
        self.pending_conf = (self.commit + 1..=self.log.last())
            .filter(|&i| {
                i > self.conf_index
                    && matches!(
                        self.log.entry(i).map(|e| &e.kind),
                        Some(EntryKind::Config(_))
                    )
            })
            .max()
            .unwrap_or(0);
        self.uncommitted = (self.commit + 1..=self.log.last())
            .filter_map(|i| self.log.entry(i).map(Entry::size))
            .sum();
        let noop = Entry {
            term: self.term,
            index: next,
            kind: EntryKind::Noop,
            data: Bytes::new(),
        };
        self.uncommitted += noop.size();
        self.log.push(noop);
        self.broadcast_append();
        if self.membership.is_joint() && self.pending_conf == 0 {
            self.leave_joint();
        }
    }
}
