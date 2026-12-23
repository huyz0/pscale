//! The voter's side of recovery (model: RecoverPrepare, RecoverCommit).

use super::*;

impl Raft {
    // ---- recovery (model: RecoverPrepare, RecoverCommit) -------------------------------

    pub(super) fn step_recovery(&mut self, m: Message) {
        let binding = self.rules().promise_binding;
        match m.body {
            Body::Ask { epoch } => {
                if epoch >= self.epoch && !self.led() {
                    self.send(m.from, Body::Willing { epoch });
                }
            }
            Body::Promise { epoch } => {
                // RecoverPrepare: persist the promise, then report the persisted log.
                if epoch <= self.epoch || epoch < self.promised {
                    return;
                }
                if self.led() {
                    return;
                }
                if epoch == self.promised {
                    match self.promised_to {
                        // The same recoverer again (a resend or a duplicate): the binding and
                        // any adoption stand; it gets its report again.
                        Some((r, _)) if r == m.from => {}
                        Some((_, true)) if binding => return,
                        // Released from it: its recovery is over, and this message late.
                        None => return,
                        _ => self.promised_to = Some((m.from, false)),
                    }
                } else {
                    // A later epoch was claimed, so no earlier recovery can install any more: an
                    // adoption for one binds no longer.
                    self.promised = epoch;
                    self.promised_to = Some((m.from, false));
                }
                self.hs_dirty = true;
                if self.rules().promise_fences && self.role != Role::Follower {
                    // The promise binds the promiser's own role (the model's first finding).
                    self.become_follower(self.term, None);
                }
                self.pending_report = Some(m.from);
            }
            Body::AdoptFrom {
                epoch,
                last_term,
                last_index,
                targets,
                recoverer,
            } => {
                if !self.bound_to(epoch, recoverer, binding) {
                    self.refuse_adoption(epoch, recoverer);
                    return;
                }
                if self.log.term(last_index) != Some(last_term) {
                    self.send(recoverer, Body::AdoptFailed { epoch });
                    return;
                }
                for (t, held) in targets {
                    if t == self.cfg.id {
                        self.adopt(epoch, recoverer, last_index);
                        continue;
                    }
                    // A target that lacks what was purged here begins its log where this one does.
                    let prev = held.max(self.log.first() - 1).min(last_index);
                    let Some(prev_term) = self.log.term(prev) else {
                        continue;
                    };
                    let entries = self.log.slice(prev + 1, last_index, usize::MAX);
                    self.send(
                        t,
                        Body::Adopt {
                            epoch,
                            prev_index: prev,
                            prev_term,
                            entries,
                            last_index,
                            recoverer,
                            base: (prev + 1 == self.log.first()).then(|| self.base()),
                        },
                    );
                }
            }
            Body::Adopt {
                epoch,
                prev_index,
                prev_term,
                entries,
                last_index,
                recoverer,
                base,
            } => {
                if !self.bound_to(epoch, recoverer, binding) {
                    self.refuse_adoption(epoch, recoverer);
                    return;
                }
                if let Some(base) = base.filter(|b| b.index == prev_index) {
                    self.begin_at(base);
                }
                if self.log.term(prev_index) != Some(prev_term) {
                    self.send(recoverer, Body::AdoptFailed { epoch });
                    return;
                }
                self.log.append_after(&entries);
                self.adopt(epoch, recoverer, last_index);
            }
            Body::Install {
                epoch,
                voters,
                leader,
                term,
            } => {
                if epoch == self.epoch && epoch > 0 {
                    self.send_persisted(m.from, Body::Installed { epoch });
                    return;
                }
                if !self.bound_to(epoch, m.from, binding) {
                    return;
                }
                // RecoverCommit, this voter's part: the new configuration at a term above
                // every reported one; the leader serves no read for one lease.
                self.epoch = epoch;
                self.promised = epoch;
                self.promised_to = None;
                self.term = self.term.max(term);
                self.vote = Some(leader);
                self.membership = Membership::new(voters);
                self.conf_index = self.log.last();
                self.hs_dirty = true;
                if leader == self.cfg.id {
                    // AZ safety §2 rule 6: nothing is served, written or read, until the old
                    // leader's lease has run out.
                    self.read_blocked_until = self.now + self.cfg.lease_ticks;
                    self.become_leader();
                } else {
                    self.become_follower(self.term, Some(leader));
                }
                self.send_persisted(m.from, Body::Installed { epoch });
            }
            _ => {}
        }
    }

    /// Whether a recovery has this voter's promise: it is out of its group until it is installed in
    /// the next epoch or released.
    pub(super) fn is_bound(&self) -> bool {
        self.promised > self.epoch && self.promised_to.is_some()
    }

    /// Answers a message of the group while a recovery has this voter's promise. Its leader is told,
    /// and may end the recovery; a release ends the promise.
    pub(super) fn refuse(&mut self, m: &Message) {
        match m.body {
            Body::Append { .. } | Body::Reset { .. } if m.epoch == self.epoch => {
                let epoch = self.promised;
                self.send(m.from, Body::Refused { epoch });
            }
            // The epoch stays promised, to nobody: a late message of that recovery binds no more.
            Body::Release { through } if m.epoch == self.epoch && self.promised <= through => {
                self.promised_to = None;
                self.hs_dirty = true;
                self.election_elapsed = 0;
            }
            _ => {}
        }
    }

    /// `from` adopted for the recovery that installed this epoch and never heard that it won: its
    /// leader tells it, whatever it waits for itself, as it may be this voter. A configuration is in
    /// effect from its commit on, or from the install, whose log this voter holds.
    pub(super) fn admit(&mut self, from: NodeId) {
        if self.role == Role::Leader && self.membership.nodes().contains(&from) {
            let (membership, conf_index) = (self.membership.clone(), self.conf_index);
            let body = Body::Admit {
                membership,
                conf_index,
            };
            self.send(from, body);
        }
    }

    /// A message of a later epoch, from its leader: this voter belongs to it if it adopted for the
    /// recovery that installed it. As the install would have done, with what the group is now.
    pub(super) fn join_epoch(&mut self, m: Message) {
        let adopted = matches!(self.promised_to, Some((_, true)));
        if m.epoch != self.promised || !adopted {
            return;
        }
        match m.body {
            Body::Append { .. } | Body::Reset { .. } => {
                self.send(m.from, Body::Refused { epoch: m.epoch });
            }
            Body::Admit {
                membership,
                conf_index,
            } => {
                self.epoch = m.epoch;
                self.promised_to = None;
                if m.term > self.term {
                    (self.term, self.vote) = (m.term, Some(m.from));
                }
                (self.membership, self.conf_index) = (membership, conf_index);
                self.hs_dirty = true;
                self.become_follower(self.term, Some(m.from));
            }
            _ => {}
        }
    }

    /// `from` cannot follow this leader: it promised `epoch`. The record is written again, which
    /// makes the CAS of every recovery that claimed before fail; then the voter is free.
    pub(super) fn release(&mut self, from: NodeId, epoch: Epoch) {
        if epoch <= self.released {
            let through = self.released;
            self.send(from, Body::Release { through });
        } else if self.now >= self.release_after && self.can_change() {
            let same = self.membership.clone();
            self.out_cas = Some(self.record_for(&same));
            self.conf_step = Some((ConfStep::Release(epoch), same));
        }
    }

    /// Whether the config record is about to be written only to end the recoveries that claimed
    /// before: its version must then be read after they were heard of.
    pub fn releasing(&self) -> bool {
        matches!(self.conf_step, Some((ConfStep::Release(_), _)))
    }

    /// Whether the group works as far as this voter knows. Then it needs no recovery: a node cut
    /// off from the leader alone must not unseat it. Staying silent is a lost message to the model:
    /// the promises a recovery gets still meet every commit quorum, and a leader without a quorum
    /// steps down within an election timeout.
    fn led(&self) -> bool {
        self.cfg.check_quorum && (self.role == Role::Leader || self.hears_leader())
    }

    /// A recoverer of the epoch this voter promised, but not the one it is bound to, is told
    /// so, so that it abandons instead of waiting (an older epoch is ignored).
    fn refuse_adoption(&mut self, epoch: Epoch, recoverer: NodeId) {
        if epoch == self.promised && epoch > self.epoch {
            self.send(recoverer, Body::AdoptFailed { epoch });
        }
    }

    pub(super) fn bound_to(&self, epoch: Epoch, recoverer: NodeId, binding: bool) -> bool {
        if epoch < self.epoch || epoch != self.promised {
            return false;
        }
        // Unbound (the planted failure), a survivor takes any recoverer's word for the epoch,
        // even once it has installed it.
        !binding || (epoch > self.epoch && self.promised_to.is_some_and(|(r, _)| r == recoverer))
    }

    pub(super) fn adopt(&mut self, epoch: Epoch, recoverer: NodeId, last_index: Index) {
        if self.log.last() < last_index {
            // The chosen log did not arrive whole: never claim to hold it.
            self.send(recoverer, Body::AdoptFailed { epoch });
            return;
        }
        self.log.truncate_after(last_index);
        if let Some(p) = self.promised_to.as_mut() {
            p.1 = true;
        }
        self.commit = self.commit.min(last_index);
        self.hs_dirty = true;
        self.send_persisted(recoverer, Body::Adopted { epoch, last_index });
    }
}
