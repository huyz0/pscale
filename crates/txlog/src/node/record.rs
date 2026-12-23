//! A node's part in its groups' config records: when it reads one, what it writes over one, and
//! the recovery it runs from one (OQ-50).

use pscale_blob::Version;
use pscale_raft::{ConfigRecord, Epoch, NodeId, ProposeError, RecoveryPhase, Role, Term};
use pscale_sim::LogDisk;

use super::{Group, Node};
use crate::host::{CasOrigin, ConfigRequest, GroupId, Host};
use crate::seal::Ciphers;

/// What a node knows of a group's config record.
#[derive(Default)]
pub(super) struct Record {
    pub(super) version: Option<Version>,
    /// The highest epoch claimed in it at `version`.
    claimed: Epoch,
    /// The term this node was in when it learnt `version`.
    seen: Term,
    /// What this node, as the leader of that term, writes once it has read the record again, and the
    /// ticks since it asked for it.
    waits: Option<(Term, ConfigRecord, u64)>,
    /// The version the recovery here goes by: of the record it began with, then of its own writes. Not
    /// `version`: this node may come to lead meanwhile, and what it writes then must end the recovery.
    pub(super) recovers: Option<Version>,
    /// The number of the last write a recovery here asked for.
    pub(super) question: u64,
    /// The record was asked for because there is no leader.
    lost: bool,
}

impl Group {
    /// One tick of this node's part in the record. Whether to read it: to start a recovery, after
    /// `after` ticks without a leader, or again for a write that waits for it.
    pub(super) fn keep_record(&mut self, me: NodeId, after: u64) -> bool {
        let without_leader = self.raft.without_leader();
        if let Some(r) = self.recoverer.as_mut() {
            r.tick();
            // A later recovery has begun, or none is needed after all.
            if self.raft.promised() > r.epoch()
                || (r.phase() == RecoveryPhase::Asking && !without_leader)
            {
                self.recoverer = None;
            }
        }
        if let Some((term, _, asked)) = self.record.waits.as_mut() {
            if *term != self.raft.term() || self.raft.role() != Role::Leader {
                self.record.waits = None;
            } else {
                *asked += 1;
                if *asked >= after {
                    *asked = 0;
                    return true;
                }
            }
        }
        if without_leader && self.raft.membership().is_voter(me) {
            self.leaderless += 1;
        } else {
            self.leaderless = 0;
            self.record.lost = false;
        }
        if self.leaderless < after || self.recovers() {
            return false;
        }
        self.leaderless = 0;
        self.record.lost = true;
        true
    }

    /// Whether a recovery runs here that has not written its configuration yet.
    fn recovers(&self) -> bool {
        self.recoverer
            .as_ref()
            .is_some_and(|r| r.phase() != RecoveryPhase::Installing)
    }

    /// What to ask of the config store to have `record` written by the leader here. The version
    /// known may be from before another leader or a claim changed the record, unless it was learnt in this
    /// term: then a rival's write is a reason to be refused.
    pub(super) fn write_record(&mut self, group: GroupId, record: ConfigRecord) -> ConfigRequest {
        let term = self.raft.term();
        let known = self.record.version.is_some() && self.record.seen == term;
        if known && !self.raft.releasing() {
            return self.leaders_cas(group, record);
        }
        self.record.waits = Some((term, record, 0));
        ConfigRequest::Read { group }
    }

    fn leaders_cas(&self, group: GroupId, mut record: ConfigRecord) -> ConfigRequest {
        record.claimed = self.record.claimed;
        ConfigRequest::Cas {
            group,
            origin: CasOrigin::Leader(self.raft.term()),
            expected: self.record.version.clone(),
            record,
        }
    }
}

impl<D: LogDisk, C: Ciphers> Node<D, C> {
    /// The config store's answer to a read: `record` at `version`. Starts a recovery of it,
    /// unless this node is not among the voters it names: a node left out by an earlier
    /// recovery keeps its old configuration and must not keep fencing the new one.
    pub fn config_read(
        &mut self,
        host: &mut impl Host,
        group: GroupId,
        record: ConfigRecord,
        version: Version,
    ) {
        let me = self.id;
        let (gather, retry) = (self.settings.gather_ticks, self.settings.retry_ticks);
        let make = self.settings.recoverer;
        if let Some(g) = self.groups.get_mut(&group) {
            g.record.version = Some(version.clone());
            g.record.claimed = record.claimed;
            // A recovery this leader was left out of, or a later leader, has written the record: what
            // it would write now is of a configuration that is over.
            let over = record.epoch != g.raft.epoch() || record.term > g.raft.term();
            // Nor may it later in this term, by the version it knows now.
            g.record.seen = if over { 0 } else { g.raft.term() };
            if let Some((voters, learners)) = g.change.take() {
                let changed = if over {
                    Err(ProposeError::NotLeader(None))
                } else {
                    g.raft.change_membership(voters, learners)
                };
                if let Err(why) = changed {
                    host.change_refused(group, why);
                }
            }
            if let Some((term, write, _)) = g.record.waits.take()
                && term == g.raft.term()
            {
                if over {
                    g.raft.superseded(term);
                } else {
                    host.config(g.leaders_cas(group, write));
                }
            }
            if g.recoverer
                .as_ref()
                .is_some_and(|r| r.phase() == RecoveryPhase::Installing && record.epoch > r.epoch())
            {
                g.recoverer = None;
            }
            // What a recovery installed from here does not work: another starts from there.
            if std::mem::take(&mut g.record.lost)
                && g.raft.without_leader()
                && !g.recovers()
                && record.quorum_set().contains(&me)
            {
                g.record.recovers = Some(version);
                g.recoverer = Some(make(me, record, gather, retry));
            }
        }
        self.pump(host);
    }

    /// The config store's answer to a CAS: `version` is the record's new version on success.
    pub fn cas_done(
        &mut self,
        host: &mut impl Host,
        group: GroupId,
        origin: CasOrigin,
        version: Option<Version>,
    ) {
        if let Some(g) = self.groups.get_mut(&group) {
            let ok = version.is_some();
            match origin {
                CasOrigin::Leader(term) => {
                    if ok {
                        g.record.version = version;
                        g.record.seen = g.raft.term();
                    }
                    g.raft.cas_done(term, ok);
                }
                CasOrigin::Recoverer(question) if question == g.record.question => {
                    if ok {
                        g.record.recovers = version;
                        // A leader here reads the record again.
                        g.record.seen = 0;
                    }
                    if let Some(r) = g.recoverer.as_mut() {
                        r.cas_done(ok);
                    }
                }
                CasOrigin::Recoverer(_) => {}
            }
        }
        self.pump(host);
    }
}
