//! Message handling, log replication and commit.

use super::*;

impl Raft {
    // ---- messages ---------------------------------------------------------------------

    /// Handles a message from a voter or a recoverer.
    pub fn step(&mut self, m: Message) {
        match m.body {
            Body::Ask { .. }
            | Body::Promise { .. }
            | Body::AdoptFrom { .. }
            | Body::Adopt { .. }
            | Body::Install { .. } => {
                return self.step_recovery(m);
            }
            Body::Willing { .. }
            | Body::Report { .. }
            | Body::Adopted { .. }
            | Body::AdoptFailed { .. }
            | Body::Installed { .. } => {
                return;
            }
            _ => {}
        }
        // Rule 3: a promise refuses every older epoch. A message of another epoch is from a
        // configuration this voter is not in, unless it should be.
        if m.epoch < self.epoch {
            if m.body == (Body::Refused { epoch: self.epoch }) {
                self.admit(m.from);
            }
            return;
        }
        if self.rules().promise_fences && m.epoch < self.promised && self.is_bound() {
            self.refuse(&m);
            return;
        }
        if m.epoch != self.epoch {
            self.join_epoch(m);
            return;
        }
        if let Body::Refused { epoch } = m.body {
            // Of whatever term: a bound voter takes no term from its group either.
            if self.role == Role::Leader {
                self.release(m.from, epoch);
            }
            return;
        }
        if !self.check_term(&m) {
            return;
        }
        match m.body {
            Body::PreVote {
                last_term,
                last_index,
            } => {
                let can = self.vote == Some(m.from)
                    || (self.vote.is_none() && self.leader.is_none())
                    || m.term > self.term;
                let granted = can && self.log.is_up_to_date(last_term, last_index);
                let t = if granted { m.term } else { self.term };
                self.send_term(m.from, t, Body::PreVoteResp { granted });
            }
            Body::Vote {
                last_term,
                last_index,
                ..
            } => {
                let can =
                    self.vote == Some(m.from) || (self.vote.is_none() && self.leader.is_none());
                if can && self.log.is_up_to_date(last_term, last_index) {
                    self.vote = Some(m.from);
                    self.hs_dirty = true;
                    self.election_elapsed = 0;
                    self.send_persisted(m.from, Body::VoteResp { granted: true });
                } else {
                    self.send(m.from, Body::VoteResp { granted: false });
                }
            }
            Body::PreVoteResp { granted } => {
                if self.role == Role::PreCandidate {
                    self.votes.insert(m.from, granted);
                    self.tally();
                }
            }
            Body::VoteResp { granted } => {
                if self.role == Role::Candidate {
                    self.votes.insert(m.from, granted);
                    self.tally();
                }
            }
            Body::Append {
                prev_index,
                prev_term,
                entries,
                commit,
                ctx,
            } => {
                if self.role != Role::Follower {
                    self.become_follower(self.term, Some(m.from));
                }
                self.leader = Some(m.from);
                self.election_elapsed = 0;
                self.handle_append(m.from, prev_index, prev_term, &entries, commit, ctx);
            }
            Body::Reset { base, ctx } => {
                if self.role != Role::Follower {
                    self.become_follower(self.term, Some(m.from));
                }
                self.leader = Some(m.from);
                self.election_elapsed = 0;
                self.handle_reset(m.from, base, ctx);
            }
            Body::AppendResp { reject, index, ctx } => {
                if self.role == Role::Leader {
                    self.handle_append_resp(m.from, reject, index, ctx);
                }
            }
            Body::TimeoutNow if self.promotable() => self.campaign(false, true),
            _ => {}
        }
    }

    /// Raft's term rules; false drops the message.
    pub(super) fn check_term(&mut self, m: &Message) -> bool {
        let in_lease =
            self.cfg.check_quorum && (self.hears_leader() || self.now < self.restart_lease_until);
        if m.term > self.term {
            match m.body {
                Body::PreVote { .. } => return !in_lease,
                Body::Vote { transfer, .. } => {
                    if in_lease && !transfer {
                        return false;
                    }
                }
                Body::PreVoteResp { granted: true } => return true,
                _ => {}
            }
            let leads = matches!(m.body, Body::Append { .. } | Body::Reset { .. });
            let leader = leads.then_some(m.from);
            self.become_follower(m.term, leader);
            true
        } else if m.term < self.term {
            match m.body {
                Body::Append { ctx, .. } | Body::Reset { ctx, .. }
                    if self.cfg.check_quorum || self.cfg.pre_vote =>
                {
                    // Tell a deposed leader of the newer term.
                    self.send(
                        m.from,
                        Body::AppendResp {
                            reject: true,
                            index: 0,
                            ctx,
                        },
                    );
                }
                Body::PreVote { .. } => {
                    self.send(m.from, Body::PreVoteResp { granted: false });
                }
                _ => {}
            }
            false
        } else {
            true
        }
    }

    /// Model: Replicate (the follower's half).
    pub(super) fn handle_append(
        &mut self,
        from: NodeId,
        prev_index: Index,
        prev_term: Term,
        entries: &[Entry],
        commit: Index,
        ctx: u64,
    ) {
        if prev_index < self.commit {
            let index = self.commit;
            self.send_persisted(
                from,
                Body::AppendResp {
                    reject: false,
                    index,
                    ctx,
                },
            );
            return;
        }
        if self.log.term(prev_index) == Some(prev_term) {
            let last_new = if entries.is_empty() {
                prev_index
            } else {
                self.log.append_after(entries)
            };
            let c = commit.min(last_new);
            if c > self.commit {
                self.advance_commit(c);
            }
            // A follower acknowledges only what is durable: sent after persistence.
            self.send_persisted(
                from,
                Body::AppendResp {
                    reject: false,
                    index: last_new,
                    ctx,
                },
            );
        } else {
            let hint = if prev_index > self.log.last() {
                self.log.last()
            } else {
                // Skip back over the conflicting term.
                let t = self.log.term(prev_index);
                let mut i = prev_index - 1;
                while i > self.commit && self.log.term(i) == t {
                    i -= 1;
                }
                i
            };
            self.send(
                from,
                Body::AppendResp {
                    reject: true,
                    index: hint,
                    ctx,
                },
            );
        }
    }

    pub(super) fn handle_append_resp(
        &mut self,
        from: NodeId,
        reject: bool,
        index: Index,
        ctx: u64,
    ) {
        let last = self.log.last();
        let Some(pr) = self.progress.get_mut(&from) else {
            return;
        };
        pr.active = true;
        // Reads and the lease move only when a follower acknowledges a newer heartbeat.
        let ctx_up = ctx > pr.acked_ctx;
        pr.acked_ctx = pr.acked_ctx.max(ctx);
        if reject {
            if index < pr.matched {
                return;
            }
            pr.next = (index + 1)
                .min(pr.next.saturating_sub(1))
                .max(pr.matched + 1);
            pr.probing = true;
            pr.probe_sent = false;
            pr.inflight.clear();
            self.send_append(from, true);
        } else {
            // Commit can move only when a match passes it.
            let may_commit = index > pr.matched && index > self.commit;
            let progress = index > pr.matched;
            if progress {
                pr.matched = index;
            }
            pr.next = pr.next.max(index + 1);
            pr.inflight.retain(|&i| i > index);
            // A heartbeat's answer that moves nothing while appends are in flight: they may have
            // been lost. Free one slot and send, so a gap meets the follower's reject and resets
            // the window. The answer to an append says nothing of the ones after it.
            let lost = ctx_up && !progress && !pr.probing && !pr.inflight.is_empty();
            if lost && pr.inflight.len() >= self.cfg.max_inflight {
                pr.inflight.pop_front();
            }
            if pr.probing {
                pr.probing = false;
                pr.next = index + 1;
            }
            pr.probe_sent = false;
            let lost = lost && pr.next > last;
            let caught_up = pr.matched >= last;
            if may_commit {
                self.maybe_commit();
            }
            if let Some((target, _, sent)) = self.transfer
                && target == from
                && caught_up
                && !sent
            {
                self.send_timeout_now(from);
                if let Some(t) = self.transfer.as_mut() {
                    t.2 = true;
                }
            }
            self.send_append(from, lost);
        }
        if ctx_up {
            self.process_reads();
        }
    }

    /// Sends `to` the entries it lacks; an empty append only when `empty_ok`.
    pub(super) fn send_append(&mut self, to: NodeId, empty_ok: bool) {
        let Some(pr) = self.progress.get(&to) else {
            return;
        };
        if pr.probing && pr.probe_sent {
            return;
        }
        if !pr.probing && pr.inflight.len() >= self.cfg.max_inflight {
            return;
        }
        let next = pr.next;
        if next < self.log.first() {
            self.send_reset(to);
            return;
        }
        let has = next <= self.log.last();
        if !has && !empty_ok {
            return;
        }
        let prev_index = next - 1;
        let prev_term = self.log.term(prev_index).expect("prev is held");
        let entries: Arc<[Entry]> = if !has {
            self.no_entries.clone()
        } else {
            match &self.append_cache {
                Some((from, to, e)) if *from == next && *to == self.log.last() => e.clone(),
                _ => {
                    let e = self
                        .log
                        .shared_slice(next, self.log.last(), self.cfg.max_append_bytes);
                    self.append_cache = Some((next, self.log.last(), e.clone()));
                    e
                }
            }
        };
        let last_sent = entries.last().map(|e| e.index);
        let (commit, ctx) = (self.commit, self.ctx);
        let pr = self.progress.get_mut(&to).expect("checked");
        // What it can commit on this append: no further than the append reaches.
        pr.told = pr.told.max(commit.min(last_sent.unwrap_or(prev_index)));
        if pr.probing {
            pr.probe_sent = true;
        } else if let Some(l) = last_sent {
            pr.next = l + 1;
            pr.inflight.push_back(l);
        }
        self.send(
            to,
            Body::Append {
                prev_index,
                prev_term,
                entries,
                commit,
                ctx,
            },
        );
    }

    /// The peers, in a reused buffer; give it back with `self.peers = peers`.
    fn take_peers(&mut self) -> Vec<NodeId> {
        let mut peers = std::mem::take(&mut self.peers);
        peers.clear();
        peers.extend(self.progress.keys().copied());
        peers
    }

    pub(super) fn broadcast_append(&mut self) {
        let peers = self.take_peers();
        for &p in &peers {
            self.send_append(p, false);
        }
        self.peers = peers;
    }

    /// Tells the followers what is committed, if no append did: at a tick, so that commits cost
    /// no messages of their own while entries follow each other. A probing one hears it once its
    /// log is found.
    pub(super) fn tell_commit(&mut self) {
        if !std::mem::take(&mut self.untold) {
            return;
        }
        let peers = self.take_peers();
        for &p in &peers {
            let behind = |r: &Self| r.progress[&p].told < r.commit;
            if behind(self) && !self.progress[&p].probing {
                self.send_append(p, true);
            }
            self.untold |= behind(self);
        }
        self.peers = peers;
    }

    pub(super) fn broadcast_heartbeat(&mut self) {
        self.ctx += 1;
        self.ctx_sent.push_back((self.ctx, self.now));
        if self.ctx_sent.len() > 64 {
            self.ctx_sent.pop_front();
        }
        let peers = self.take_peers();
        for &p in &peers {
            let pr = &self.progress[&p];
            // A probing peer's match is unknown: ask at the probe's position, which the leader
            // holds, rather than at 0, which a purged log no longer does.
            let prev_index = if pr.probing { pr.next - 1 } else { pr.matched };
            let Some(prev_term) = self.log.term(prev_index) else {
                self.send_reset(p);
                continue;
            };
            if pr.probing {
                self.progress.get_mut(&p).expect("peer").probe_sent = false;
            }
            let (commit, ctx) = (self.commit.min(prev_index), self.ctx);
            self.send(
                p,
                Body::Append {
                    prev_index,
                    prev_term,
                    entries: self.no_entries.clone(),
                    commit,
                    ctx,
                },
            );
        }
        self.peers = peers;
        self.process_reads();
    }

    /// Model: Ack. The leader commits the highest index a quorum holds durably, if it is of
    /// its own term (Raft §5.4.2; the model's `CurrentTermCommit`).
    pub(super) fn maybe_commit(&mut self) {
        let mut moved = false;
        loop {
            let q = self.quorum_by(self.log.stable, |p| p.matched);
            if q <= self.commit || q > self.log.last() {
                break;
            }
            if self.rules().current_term_commit && self.log.term(q) != Some(self.term) {
                break;
            }
            let conf = self.conf_index;
            self.advance_commit(q);
            moved = true;
            // A configuration applied on the way changes whose acks count: count again, or an
            // entry the new voters already hold waits for a write that may never come.
            if self.conf_index == conf || self.role != Role::Leader {
                break;
            }
        }
        if moved && self.role == Role::Leader {
            self.untold = true;
            if self.committed_in_term() && !self.reads_waiting_commit.is_empty() {
                let waiting = std::mem::take(&mut self.reads_waiting_commit);
                for id in waiting {
                    let _ = self.read_index(id);
                }
            }
        }
    }

    /// Moves the commit index to `c`, applying every configuration entry on the way.
    pub(super) fn advance_commit(&mut self, c: Index) {
        let old = self.commit;
        self.commit = c;
        self.commit_dirty = true;
        for i in old + 1..=c {
            let Some(e) = self.log.entry(i) else { continue };
            if self.role == Role::Leader {
                self.uncommitted = self.uncommitted.saturating_sub(e.size());
            }
            if let EntryKind::Config(m) = &e.kind
                && i > self.conf_index
            {
                let m = m.clone();
                self.apply_conf(i, m);
            }
        }
    }
}
