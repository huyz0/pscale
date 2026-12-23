//! Client operations: proposals, membership changes, leader transfer and reads.

use super::*;

impl Raft {
    // ---- client operations ------------------------------------------------------------

    pub(super) fn check_leading(&self) -> Result<(), ProposeError> {
        if self.role != Role::Leader {
            return Err(ProposeError::NotLeader(self.leader));
        }
        if self.transfer.is_some() {
            return Err(ProposeError::Transferring);
        }
        if self.now < self.read_blocked_until {
            return Err(ProposeError::Starting);
        }
        Ok(())
    }

    /// Proposes an entry whose payload `data` builds from its term and index (so records can
    /// be sealed under their entry key). Returns where it will sit if it commits.
    pub fn propose_with(
        &mut self,
        size_hint: usize,
        data: impl FnOnce(Term, Index) -> Bytes,
    ) -> Result<(Term, Index), ProposeError> {
        self.check_leading()?;
        let fits = |size: usize| self.uncommitted + size + 32 <= self.cfg.max_uncommitted_bytes;
        if !fits(size_hint) {
            return Err(ProposeError::Backpressure);
        }
        let (term, index) = (self.term, self.log.last() + 1);
        let data = data(term, index);
        if !fits(data.len()) {
            // An undersized hint: refused after all, so the bound holds.
            return Err(ProposeError::Backpressure);
        }
        let e = Entry {
            term,
            index,
            kind: EntryKind::Normal,
            data,
        };
        self.uncommitted += e.size();
        self.log.push(e);
        self.broadcast_append();
        Ok((term, index))
    }

    /// Proposes `data` as is.
    pub fn propose(&mut self, data: Bytes) -> Result<(Term, Index), ProposeError> {
        self.propose_with(data.len(), |_, _| data)
    }

    /// Starts a membership change to `voters` and `learners`: through joint consensus when the
    /// voters change, in one step when only learners do. The config record is CASed first
    /// (rule 1); the change proceeds on [`Raft::cas_done`].
    pub fn change_membership(
        &mut self,
        voters: BTreeSet<NodeId>,
        learners: BTreeSet<NodeId>,
    ) -> Result<(), ProposeError> {
        self.check_leading()?;
        if !self.can_change() {
            return Err(ProposeError::ChangeInProgress);
        }
        if voters.is_empty() || voters.len() > MAX_VOTERS || !voters.is_disjoint(&learners) {
            return Err(ProposeError::Invalid);
        }
        let (step, target) = if voters == self.membership.voters {
            (
                ConfStep::Single,
                Membership {
                    voters,
                    outgoing: BTreeSet::new(),
                    learners,
                },
            )
        } else {
            (
                ConfStep::Enter,
                Membership {
                    voters,
                    outgoing: self.membership.voters.clone(),
                    learners,
                },
            )
        };
        self.out_cas = Some(self.record_for(&target));
        self.conf_step = Some((step, target));
        Ok(())
    }

    /// Whether no change of the membership is under way.
    pub(super) fn can_change(&self) -> bool {
        self.conf_step.is_none()
            && self.pending_conf <= self.conf_index
            && !self.membership.is_joint()
    }

    /// The config record CAS of the running change finished: on success the change's entry
    /// is proposed; on a refusal the change is abandoned and this leader steps down, but for a write that only
    /// frees a voter: that is tried again later. `term` is
    /// the CASed record's: an answer to an earlier leadership's CAS is ignored, since this
    /// leadership's own CAS has not landed.
    pub fn cas_done(&mut self, term: Term, ok: bool) {
        if self.role != Role::Leader || term != self.term || self.conf_step.is_none() {
            return;
        }
        let Some((step, target)) = self.conf_step.take() else {
            return;
        };
        match step {
            // Whoever refuses the next heartbeat is told.
            ConfStep::Release(epoch) if ok => self.released = epoch,
            // The group works without the voter that waits for this, and a store that fails is no reason to
            // stop it. If a recovery has won, the next read of the record says so.
            ConfStep::Release(_) => self.release_after = self.now + self.cfg.election_ticks,
            _ if ok => self.propose_conf(target),
            _ => self.become_follower(self.term, None),
        }
    }

    /// The config record belongs to a later configuration: the leader of `term` is over.
    pub fn superseded(&mut self, term: Term) {
        if self.role == Role::Leader && term == self.term {
            self.become_follower(self.term, None);
        }
    }

    fn propose_conf(&mut self, target: Membership) {
        let e = Entry {
            term: self.term,
            index: self.log.last() + 1,
            kind: EntryKind::Config(target),
            data: Bytes::new(),
        };
        self.pending_conf = e.index;
        self.uncommitted += e.size();
        self.log.push(e);
        self.broadcast_append();
    }

    /// Hands leadership to `to`, a voter: it campaigns once caught up. Lease reads stop now.
    pub fn transfer_leader(&mut self, to: NodeId) -> Result<(), ProposeError> {
        self.check_leading()?;
        if to == self.cfg.id || !self.membership.is_voter(to) || !self.progress.contains_key(&to) {
            return Err(ProposeError::Invalid);
        }
        self.transfer = Some((to, self.now, false));
        self.lease_until = 0;
        if self.progress[&to].matched >= self.log.last() {
            self.send_timeout_now(to);
            if let Some(t) = self.transfer.as_mut() {
                t.2 = true;
            }
        } else {
            self.send_append(to, false);
        }
        Ok(())
    }

    /// Whether a leader transfer is running.
    pub fn transferring(&self) -> bool {
        self.transfer.is_some()
    }

    /// A linearizable read by ReadIndex: served after a quorum confirms this leader.
    pub fn read_index(&mut self, id: u64) -> Result<(), ReadError> {
        if self.role != Role::Leader {
            return Err(ReadError::NotLeader(self.leader));
        }
        if !self.committed_in_term() {
            self.reads_waiting_commit.push(id);
            return Ok(());
        }
        self.broadcast_heartbeat();
        self.reads_pending.push(PendingRead {
            id,
            index: self.commit,
            ctx: self.ctx,
        });
        self.process_reads();
        Ok(())
    }

    /// A linearizable read under the lease, served at once or refused.
    pub fn read_lease(&mut self, id: u64) -> Result<(), ReadError> {
        if self.role != Role::Leader {
            return Err(ReadError::NotLeader(self.leader));
        }
        if !self.has_lease() {
            return Err(ReadError::NoLease);
        }
        self.out_reads.push(ReadState {
            id,
            index: self.commit,
        });
        Ok(())
    }

    pub(super) fn process_reads(&mut self) {
        if self.role != Role::Leader {
            return;
        }
        let q = self.quorum_by(self.ctx, |p| p.acked_ctx);
        if let Some(&(_, sent)) = self.ctx_sent.iter().rev().find(|(c, _)| *c <= q) {
            self.lease_until = self.lease_until.max(sent + self.cfg.lease_ticks);
        }
        while self.ctx_sent.len() > 1 && self.ctx_sent[1].0 <= q {
            self.ctx_sent.pop_front();
        }
        if self.now < self.read_blocked_until {
            return;
        }
        // Reads are queued in heartbeat order, so the confirmed ones are a prefix.
        let n = self.reads_pending.partition_point(|r| r.ctx <= q);
        self.out_reads
            .extend(self.reads_pending.drain(..n).map(|r| ReadState {
                id: r.id,
                index: r.index,
            }));
    }
}
