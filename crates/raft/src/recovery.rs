//! One recovery of a group that lost its quorum (AZ safety §2, OQ-12, OQ-50), as a pure
//! state machine: ask, claim the epoch, promise, report, adopt the chosen log, CAS the record, install.

use std::collections::{BTreeMap, BTreeSet};

use crate::types::{Body, ConfigRecord, Epoch, Index, Message, NodeId, Term, min_recoverers};

/// Where a recovery is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryPhase {
    /// Asking the voters whether they would take part.
    Asking,
    /// Waiting for the CAS that claims the epoch in the config record.
    Claiming,
    /// Collecting promises and reports.
    Promising,
    /// Waiting for survivors to persist the chosen log.
    Adopting,
    /// Waiting for the config record CAS.
    Cas,
    /// Telling survivors the new configuration.
    Installing,
    /// Every survivor installed.
    Done,
    /// Lost the CAS or the survivors: nothing was installed by this recoverer.
    Abandoned,
}

#[derive(Clone, Copy, Debug)]
struct Report {
    last_term: Term,
    last_index: Index,
    commit: Index,
    term: Term,
}

/// The recovery driver, run by one node. Racing recoverers are settled before any voter
/// promises: one of them claims the next epoch in the config record, by CAS, and the claim makes
/// the CAS of every earlier recovery fail. So whatever a survivor did for those binds it no
/// longer (model: `RecoveryClaims`).
#[derive(Debug)]
pub struct Recoverer {
    me: NodeId,
    record: ConfigRecord,
    epoch: Epoch,
    quorum: BTreeSet<NodeId>,
    min: usize,
    gather_ticks: u64,
    retry_ticks: u64,
    now: u64,
    phase_started: u64,
    phase: RecoveryPhase,
    fenced: bool,
    willing: BTreeSet<NodeId>,
    reports: BTreeMap<NodeId, Report>,
    chosen: Option<(NodeId, Term, Index)>,
    survivors: BTreeSet<NodeId>,
    adopted: BTreeSet<NodeId>,
    installed: BTreeSet<NodeId>,
    new_term: Term,
    adopt_rule: bool,
    out: Vec<Message>,
    cas: Option<ConfigRecord>,
}

/// Resends a recoverer makes in one phase, asking, promising or adopting, before it gives up.
pub const GIVE_UP_RETRIES: u64 = 10;

impl Recoverer {
    /// A recovery of the group whose record is `record`, run by `me`, at the epoch after
    /// the last one claimed. Waits up to `gather_ticks` for more survivors once it has enough, and resends
    /// every `retry_ticks`. Gives up ([`RecoveryPhase::Abandoned`]) after
    /// [`GIVE_UP_RETRIES`] resends without leaving asking, promising or adopting, counted after the
    /// gathering wait while promising: the chosen holder may have died, and a fresh recovery
    /// can then start.
    pub fn new(me: NodeId, record: ConfigRecord, gather_ticks: u64, retry_ticks: u64) -> Self {
        Self::with_rules(
            me,
            record,
            gather_ticks,
            retry_ticks,
            crate::Rules::default(),
        )
    }

    fn with_rules(
        me: NodeId,
        record: ConfigRecord,
        gather_ticks: u64,
        retry_ticks: u64,
        rules: crate::Rules,
    ) -> Self {
        let quorum = if rules.count_outgoing {
            record.quorum_set().clone()
        } else {
            record.voters.clone()
        };
        let min = if rules.min_three {
            min_recoverers(quorum.len())
        } else {
            2
        };
        let last = if rules.claim_first {
            record.claimed.max(record.epoch)
        } else {
            record.epoch
        };
        let mut r = Self {
            me,
            epoch: last + 1,
            record,
            quorum,
            min,
            gather_ticks,
            retry_ticks: retry_ticks.max(1),
            now: 0,
            phase_started: 0,
            phase: if rules.claim_first {
                RecoveryPhase::Asking
            } else {
                RecoveryPhase::Promising
            },
            fenced: false,
            willing: BTreeSet::new(),
            reports: BTreeMap::new(),
            chosen: None,
            survivors: BTreeSet::new(),
            adopted: BTreeSet::new(),
            installed: BTreeSet::new(),
            new_term: 0,
            adopt_rule: rules.adopt_chosen,
            out: Vec::new(),
            cas: None,
        };
        if rules.claim_first {
            r.send_asks();
        } else {
            r.send_promises();
        }
        r
    }

    /// The same, with rules switched off for a planted failure.
    #[cfg(feature = "mutants")]
    pub fn new_with_rules(
        me: NodeId,
        record: ConfigRecord,
        gather_ticks: u64,
        retry_ticks: u64,
        rules: crate::Rules,
    ) -> Self {
        Self::with_rules(me, record, gather_ticks, retry_ticks, rules)
    }

    /// Says that `me` is itself fenced ([`crate::Raft::fenced`]): then voters that hear a leader
    /// are willing too.
    pub fn fenced(mut self) -> Self {
        self.fenced = true;
        for m in &mut self.out {
            if let Body::Ask { fenced, .. } = &mut m.body {
                *fenced = true;
            }
        }
        self
    }

    /// The epoch this recovery installs.
    pub fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// Where it is.
    pub fn phase(&self) -> RecoveryPhase {
        self.phase
    }

    /// The survivors it installs, once chosen.
    pub fn survivors(&self) -> &BTreeSet<NodeId> {
        &self.survivors
    }

    /// The fewest promises it needs.
    pub fn min_promises(&self) -> usize {
        self.min
    }

    /// Messages to send.
    pub fn take_messages(&mut self) -> Vec<Message> {
        std::mem::take(&mut self.out)
    }

    /// The record to CAS: the claim against the version this recovery read, then the new
    /// configuration against the claim's. Answer with [`Recoverer::cas_done`].
    pub fn take_cas(&mut self) -> Option<ConfigRecord> {
        self.cas.take()
    }

    fn send(&mut self, to: NodeId, body: Body) {
        self.out.push(Message {
            from: self.me,
            to,
            term: 0,
            epoch: self.record.epoch,
            body,
        });
    }

    fn send_asks(&mut self) {
        let (epoch, fenced) = (self.record.epoch, self.fenced);
        for n in self.quorum.clone() {
            if !self.willing.contains(&n) {
                self.send(n, Body::Ask { epoch, fenced });
            }
        }
    }

    fn send_promises(&mut self) {
        let epoch = self.epoch;
        let missing: Vec<NodeId> = self
            .quorum
            .iter()
            .copied()
            .filter(|n| !self.reports.contains_key(n))
            .collect();
        for n in missing {
            self.send(n, Body::Promise { epoch });
        }
    }

    fn send_adopt(&mut self) {
        let Some((best, last_term, last_index)) = self.chosen else {
            return;
        };
        let targets: Vec<(NodeId, Index)> = self
            .survivors
            .iter()
            .filter(|n| !self.adopted.contains(n))
            .map(|n| (*n, self.reports[n].commit))
            .collect();
        if targets.is_empty() {
            return;
        }
        let (epoch, recoverer) = (self.epoch, self.me);
        self.send(
            best,
            Body::AdoptFrom {
                epoch,
                last_term,
                last_index,
                targets,
                recoverer,
            },
        );
    }

    fn send_install(&mut self) {
        let Some((leader, _, _)) = self.chosen else {
            return;
        };
        let voters: Vec<NodeId> = self.survivors.iter().copied().collect();
        let (epoch, term) = (self.epoch, self.new_term);
        let missing: Vec<NodeId> = self
            .survivors
            .iter()
            .copied()
            .filter(|n| !self.installed.contains(n))
            .collect();
        for n in missing {
            self.send(
                n,
                Body::Install {
                    epoch,
                    voters: voters.clone(),
                    leader,
                    term,
                },
            );
        }
    }

    fn enter(&mut self, phase: RecoveryPhase) {
        self.phase = phase;
        self.phase_started = self.now;
    }

    /// Handles a survivor's answer.
    pub fn step(&mut self, m: Message) {
        match m.body {
            Body::Willing { epoch }
                if epoch == self.record.epoch
                    && self.phase == RecoveryPhase::Asking
                    && self.quorum.contains(&m.from) =>
            {
                self.willing.insert(m.from);
                self.advance();
            }
            Body::Report {
                epoch,
                last_term,
                last_index,
                commit,
            } if epoch == self.epoch
                && self.phase == RecoveryPhase::Promising
                && self.quorum.contains(&m.from) =>
            {
                self.reports.insert(
                    m.from,
                    Report {
                        last_term,
                        last_index,
                        commit,
                        term: m.term,
                    },
                );
                self.advance();
            }
            Body::Adopted { epoch, last_index }
                if epoch == self.epoch
                    && self.phase == RecoveryPhase::Adopting
                    && self.survivors.contains(&m.from)
                    && self.chosen.is_some_and(|c| c.2 == last_index) =>
            {
                self.adopted.insert(m.from);
                self.advance();
            }
            Body::AdoptFailed { epoch }
                if epoch == self.epoch && self.phase == RecoveryPhase::Adopting =>
            {
                self.survivors.remove(&m.from);
                if self.chosen.is_some_and(|c| c.0 == m.from) || self.survivors.len() < self.min {
                    self.enter(RecoveryPhase::Abandoned);
                }
                self.advance();
            }
            Body::Installed { epoch }
                if epoch == self.epoch && self.phase == RecoveryPhase::Installing =>
            {
                self.installed.insert(m.from);
                if self.installed == self.survivors {
                    self.enter(RecoveryPhase::Done);
                }
            }
            _ => {}
        }
    }

    /// One tick: gathers, resends, and moves on when enough has arrived.
    pub fn tick(&mut self) {
        self.now += 1;
        self.advance();
        if matches!(
            self.phase,
            RecoveryPhase::Asking | RecoveryPhase::Promising | RecoveryPhase::Adopting
        ) && self.now - self.phase_started > self.give_up_after()
        {
            // Nothing in this phase changes what a later recovery may do: the next one
            // claims a later epoch, which every survivor may promise.
            self.enter(RecoveryPhase::Abandoned);
            return;
        }
        if self.now > self.phase_started
            && (self.now - self.phase_started).is_multiple_of(self.retry_ticks)
        {
            match self.phase {
                RecoveryPhase::Asking => self.send_asks(),
                RecoveryPhase::Promising => self.send_promises(),
                RecoveryPhase::Adopting => self.send_adopt(),
                RecoveryPhase::Installing => self.send_install(),
                _ => {}
            }
        }
    }

    /// Ticks in the current phase before giving up: the resends, plus the gathering wait
    /// while promising, so that a long wait for more survivors is never cut short.
    fn give_up_after(&self) -> u64 {
        let gather = if self.phase == RecoveryPhase::Promising {
            self.gather_ticks
        } else {
            0
        };
        gather + GIVE_UP_RETRIES * self.retry_ticks
    }

    fn gathered(&self) -> bool {
        self.now - self.phase_started >= self.gather_ticks
    }

    fn advance(&mut self) {
        match self.phase {
            RecoveryPhase::Asking if self.willing.len() >= self.min => {
                let mut claim = self.record.clone();
                claim.claimed = self.epoch;
                claim.seq += 1;
                self.cas = Some(claim);
                self.enter(RecoveryPhase::Claiming);
            }
            RecoveryPhase::Promising => {
                let n = self.reports.len();
                if n < self.min || (n < self.quorum.len() && !self.gathered()) {
                    return;
                }
                // The most up-to-date reported log holds every committed entry: the reporters
                // meet every commit quorum.
                let (&best, r) = self
                    .reports
                    .iter()
                    .max_by(|(a, x), (b, y)| {
                        (x.last_term, x.last_index)
                            .cmp(&(y.last_term, y.last_index))
                            .then(b.cmp(a))
                    })
                    .expect("at least min reports");
                self.chosen = Some((best, r.last_term, r.last_index));
                self.new_term = self
                    .reports
                    .values()
                    .map(|r| r.term.max(r.last_term))
                    .max()
                    .unwrap_or(0)
                    .max(self.record.term)
                    + 1;
                self.survivors = self.reports.keys().copied().collect();
                if self.adopt_rule {
                    self.enter(RecoveryPhase::Adopting);
                    self.send_adopt();
                } else {
                    self.adopted = self.survivors.clone();
                    self.start_cas();
                }
            }
            RecoveryPhase::Adopting => {
                let best = self.chosen.expect("chosen").0;
                let all = self.adopted == self.survivors;
                let enough = self.gathered()
                    && self.adopted.len() >= self.min
                    && self.adopted.contains(&best);
                if all || enough {
                    // Only those that persisted the chosen log join the new configuration.
                    self.survivors = self.adopted.clone();
                    self.start_cas();
                }
            }
            _ => {}
        }
    }

    fn start_cas(&mut self) {
        self.cas = Some(ConfigRecord {
            epoch: self.epoch,
            claimed: self.epoch,
            seq: self.record.seq + 1,
            voters: self.survivors.clone(),
            outgoing: BTreeSet::new(),
            learners: BTreeSet::new(),
            term: self.new_term,
        });
        self.enter(RecoveryPhase::Cas);
    }

    /// The CAS finished: on success the voters are asked for their promises, or the survivors
    /// told; on a refusal (another recoverer or a membership change won) this recovery is
    /// abandoned.
    pub fn cas_done(&mut self, ok: bool) {
        match self.phase {
            RecoveryPhase::Claiming | RecoveryPhase::Cas if !ok => {
                self.enter(RecoveryPhase::Abandoned);
            }
            RecoveryPhase::Claiming => {
                self.record.claimed = self.epoch;
                self.record.seq += 1;
                self.enter(RecoveryPhase::Promising);
                self.send_promises();
            }
            RecoveryPhase::Cas => {
                self.enter(RecoveryPhase::Installing);
                self.send_install();
            }
            _ => {}
        }
    }
}
