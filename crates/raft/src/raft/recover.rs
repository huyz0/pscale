//! The voter's side of recovery (model: RecoverPrepare, RecoverCommit).

use super::*;

impl Raft {
    // ---- recovery (model: RecoverPrepare, RecoverCommit) -------------------------------

    pub(super) fn step_recovery(&mut self, m: Message) {
        let binding = self.rules().promise_binding;
        match m.body {
            Body::Ask { epoch, fenced } => {
                // A group with a working leader needs no recovery: a node cut off from it alone
                // must not unseat it. But a fenced voter gets back in no other way.
                let led =
                    self.cfg.check_quorum && (self.role == Role::Leader || self.hears_leader());
                if epoch >= self.epoch && (fenced || !led) {
                    self.send(m.from, Body::Willing { epoch });
                }
            }
            Body::Promise { epoch } => {
                // RecoverPrepare: persist the promise, then report the persisted log.
                if epoch <= self.epoch || epoch < self.promised {
                    return;
                }
                // Also by one that hears a leader again by now: enough voters were willing when
                // the epoch was claimed, and a promise here and there would leave those fenced.
                if epoch == self.promised {
                    match self.promised_to {
                        // The same recoverer again (a resend or a duplicate): the binding and
                        // any adoption stand; it gets its report again.
                        Some((r, _)) if r == m.from => {}
                        Some((_, true)) if binding => return,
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
                    let prev = held.min(last_index);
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
            } => {
                if !self.bound_to(epoch, recoverer, binding) {
                    self.refuse_adoption(epoch, recoverer);
                    return;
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
