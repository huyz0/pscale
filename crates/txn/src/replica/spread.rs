//! Two-phase commit across groups (decision OQ-65), on one group's replica: messages in, messages
//! out, and [`Replica::pursue`] for what time or the log brings. `model/TwoPhase.tla` is the same
//! protocol; the names of its rules are in brackets.
//!
//! A leader keeps everything here in memory only. What a new one needs is in the log: the
//! prepares without an outcome, and in the deciding group the outcomes others may ask for.

mod arrived;
mod chase;
mod pursue;
mod questions;

use std::collections::{BTreeMap, BTreeSet};

use pscale_clock::Timestamp;
use pscale_sim::{LogDisk, SimTime};
use pscale_txlog::{Ciphers, Host, Node};

use super::message::{Message, Say, TxnName};
use super::{Replica, db_of};
use crate::{BeginOptions, Branch, Commit, Outcome, Stake, Standing, TxnError, TxnId, TxnParts};

/// A transaction this group decides, until its outcome is in the log.
#[derive(Debug)]
struct Deciding {
    id: TxnId,
    db: u64,
    others: Vec<Other>,
    /// The session's transaction, if it still waits to hear.
    client: bool,
    /// This leader coordinates it. Else it leads after the one that did, and only asks.
    ours: bool,
    /// Why it aborts: what the first part to say no gave.
    refused: Option<TxnError>,
    /// The commit timestamp, or none: to abort.
    outcome: Option<Option<Timestamp>>,
    since: SimTime,
    asked: SimTime,
}

/// Another part of a transaction decided here.
#[derive(Debug)]
struct Other {
    branch: Branch,
    /// How many writes the session sent there without waiting for them.
    writes: u64,
    /// At what timestamp it prepared.
    yes: Option<Timestamp>,
}

/// An outcome on its way to the log.
#[derive(Debug)]
struct Logging {
    branch: Branch,
    /// Who waits to hear that a commit is logged here: the deciding part, and the database.
    ack: Option<(Branch, u64)>,
}

/// A leader's transactions over several groups.
#[derive(Debug, Default)]
pub(super) struct Spread {
    deciding: BTreeMap<Branch, Deciding>,
    /// Outcomes on their way to the log, by the record's id.
    logging: BTreeMap<TxnId, Logging>,
    /// The parts those are of.
    concluding: BTreeSet<Branch>,
    /// Commits decided here, the parts that have not logged them, and when they were last told.
    telling: BTreeMap<Branch, (Vec<Branch>, SimTime)>,
    /// When each prepared part last asked what became of it.
    asking: BTreeMap<Branch, SimTime>,
    /// Open transactions by name, and when it was last heard.
    names: BTreeMap<TxnName, (SimTime, Vec<TxnId>)>,
    /// The names by transaction.
    named: BTreeMap<TxnId, TxnName>,
    /// Writes that came to parts here and nobody waited for.
    arrived: BTreeMap<Branch, arrived::Arrived>,
    /// Questions to parts that have to wait for another transaction's outcome before they prepare
    /// ([`crate::Engine::waits_as`]), and for whose.
    held: BTreeMap<Branch, (Message, TxnId)>,
    chase: chase::Chase,
    out: Vec<Message>,
    /// It has taken over what an earlier leader left.
    adopted: bool,
    /// Transactions decided here that something happened to since they were last gone on with. The
    /// rest are looked at now and then.
    stirred: Vec<Branch>,
    /// The first commit decided here whose client waits only for the clocks.
    shows: Option<Timestamp>,
    /// Those whose commit was logged and nobody told of.
    news: Vec<Branch>,
    /// When it last looked for silence.
    looked: Option<SimTime>,
}

impl Spread {
    fn name_of(&self, id: TxnId) -> Option<TxnName> {
        self.named.get(&id).copied()
    }

    pub(super) fn shows(&self) -> Option<Timestamp> {
        self.shows
    }

    fn is_logging(&self, b: &Branch) -> bool {
        self.concluding.contains(b)
    }

    fn say(&mut self, to: Branch, from: Branch, db: u64, say: Say) {
        self.out.push(Message { to, from, db, say });
    }

    /// The outcome with the record `id` is no longer on its way.
    fn logged(&mut self, id: TxnId) -> Option<Logging> {
        let l = self.logging.remove(&id)?;
        self.concluding.remove(&l.branch);
        Some(l)
    }

    /// The client of `branch`'s transaction has heard how it ended.
    pub(super) fn told(&mut self, branch: &Branch) {
        if let Some(d) = self.deciding.get_mut(branch) {
            d.client = false;
            self.stirred.push(*branch);
        }
    }

    /// The log refused or dropped the record `id`: true if it was an outcome, to be logged again.
    pub(super) fn dropped(&mut self, id: TxnId) -> bool {
        let l = self.logged(id);
        self.stirred.extend(l.as_ref().map(|l| l.branch));
        l.is_some()
    }

    /// The leadership is lost: whose clients will not hear from this node how it ended.
    pub(super) fn step_down(&mut self) -> Vec<TxnId> {
        let was = std::mem::take(self);
        let waits = was.deciding.values().filter(|d| d.client);
        waits.map(|d| d.id).collect()
    }
}

impl Replica {
    /// Begins the part here of the transaction `name`: its id, and its name for the other groups.
    /// It is dropped once nobody has named it to [`Replica::keep`] for `participant_timeout`,
    /// unless it is prepared. None if this node does not serve.
    pub fn begin_part(&mut self, name: TxnName, opts: BeginOptions) -> Option<(TxnId, Branch)> {
        let now = self.engine.time();
        let id = self.engine()?.begin(opts);
        let named = self.spread.names.entry(name).or_insert((now, vec![]));
        named.0 = now;
        named.1.push(id);
        self.spread.named.insert(id, name);
        Some((id, self.branch(id)?))
    }

    /// The node `names` come from still has these transactions open.
    pub fn keep(&mut self, names: impl IntoIterator<Item = TxnName>) {
        let now = self.engine.time();
        for n in names {
            if let Some(named) = self.spread.names.get_mut(&n) {
                named.0 = now;
            }
        }
    }

    /// The same for all that began here: for a caller that ends each once its session is gone.
    pub fn keep_all(&mut self) {
        let now = self.engine.time();
        self.spread.names.values_mut().for_each(|n| n.0 = now);
    }

    /// Whether the part `b` wrote or locked something that no savepoint took back, so that its group
    /// is to be part of the commit, or read something that makes it one if any other wrote. Asked at
    /// `COMMIT`: a `ROLLBACK TO` changes the answer.
    ///
    /// # Errors
    ///
    /// The part failed, or ended with its leader or because nobody named it: what it wrote is gone,
    /// so the whole transaction is to be rolled back.
    pub fn takes_part(&self, b: &Branch) -> Result<Stake, TxnError> {
        match self.open_part(b) {
            None => Err(TxnError::SerializationFailure),
            Some(id) if !self.engine.is_active(id) => Err(TxnError::InFailedTransaction),
            Some(id) => Ok(self.engine.stake(id)),
        }
    }

    /// `COMMIT` of `id` with its parts in the groups of `others`, all with a [`Stake`], each with the
    /// number of writes that were sent there and not waited for: it prepares once they are done
    /// ([`Replica::arrived`]). This group, the first of them, decides. True: the answer comes like that
    /// of [`Replica::commit`], by [`Replica::take_acked`], [`Replica::take_failed`] or
    /// [`Replica::take_unknown`]. False: the transaction had failed, and is rolled back like the
    /// other parts, as after any error but [`TxnError::NoSuchTxn`]: that says nothing of a commit
    /// asked for before.
    ///
    /// # Panics
    ///
    /// If two parts are of one group.
    pub fn commit_with<D: LogDisk, C: Ciphers, H: Host>(
        &mut self,
        id: TxnId,
        db: u64,
        others: Vec<(Branch, u64)>,
        node: &mut Node<D, C>,
        host: &mut H,
    ) -> Result<bool, TxnError> {
        let (others, writes): (Vec<Branch>, Vec<u64>) = others.into_iter().unzip();
        // One asked for already goes on: nothing here may touch its other parts.
        let branch = self.branch(id).filter(|_| self.engine.is_open(id));
        let Some(branch) = branch else {
            return Err(TxnError::NoSuchTxn);
        };
        let mut rest = others.as_slice();
        let mut apart = true;
        while let [o, more @ ..] = rest {
            apart &= o.group != self.group && more.iter().all(|m| m.group != o.group);
            rest = more;
        }
        assert!(apart, "one part a group: {branch:?} {others:?}");
        if others.is_empty() {
            let c = self.commit(id, node, host)?;
            self.acked
                .extend(matches!(c, Commit::Done(_)).then_some(id));
            return Ok(c != Commit::RolledBack);
        }
        let parts = TxnParts {
            branch,
            decider: branch,
            others: others.clone(),
        };
        let r = self.prepare_part(id, db, parts, node, host);
        if !matches!(r, Ok(true)) {
            self.abort_others(branch, db, &others);
            return r;
        }
        let now = self.engine.time();
        for (&o, &n) in others.iter().zip(&writes) {
            self.spread.say(o, branch, db, Say::Prepare(n));
        }
        let others = others.into_iter().zip(writes);
        let d = Deciding {
            id,
            db,
            others: others
                .map(|(branch, writes)| Other {
                    branch,
                    writes,
                    yes: None,
                })
                .collect(),
            client: true,
            ours: true,
            refused: None,
            outcome: None,
            since: now,
            asked: now,
        };
        self.spread.deciding.insert(branch, d);
        // Its record may have been dropped as it was given: then the client heard.
        if self.failed.iter().any(|(f, _)| *f == id) {
            self.spread.told(&branch);
        }
        Ok(true)
    }

    /// [`Replica::prepare`] on a node whose clock is good enough, of a part that has something to
    /// prepare: one that only read is no part below SERIALIZABLE. Nor has
    /// a database that is not spread any: its commits are shown without a wait.
    fn prepare_part<D: LogDisk, C: Ciphers, H: Host>(
        &mut self,
        id: TxnId,
        db: u64,
        parts: TxnParts,
        node: &mut Node<D, C>,
        host: &mut H,
    ) -> Result<bool, TxnError> {
        let nothing = self.engine.is_active(id) && self.engine.stake(id) == Stake::Nothing;
        let refused = if !self.engine.is_bounded() {
            TxnError::ClockUnbounded
        } else if !crate::is_spread(db) || nothing {
            TxnError::NoSuchTxn
        } else {
            return self.prepare(id, parts, node, host);
        };
        let _ = self.engine.rollback(id);
        Err(refused)
    }

    /// Tells the other parts of `branch`'s transaction that it ended before it was prepared: a
    /// `ROLLBACK`, or an error. One that does not hear it ends by itself. Does nothing once its
    /// commit was asked for here, nor after this leader's term: it may be in the log then, and the
    /// next leader commits it.
    pub fn abandon(&mut self, branch: Branch, db: u64, others: &[Branch]) {
        let ours = branch.group == self.group && self.leading == Some(branch.term);
        let asked = self.spread.deciding.contains_key(&branch)
            || self.engine.standing(&branch) != Standing::None;
        if ours && !asked {
            self.abort_others(branch, db, others);
        }
    }

    /// `branch`'s transaction is aborted for good: the other parts may end.
    fn abort_others(&mut self, branch: Branch, db: u64, others: &[Branch]) {
        for &o in others {
            self.spread.say(o, branch, db, Say::Abort);
        }
    }

    /// Commits over groups that this node decides and has not finished with.
    pub fn deciding(&self) -> usize {
        self.spread.deciding.len()
    }

    /// Messages to send since the last call.
    pub fn take_messages(&mut self) -> Vec<Message> {
        std::mem::take(&mut self.spread.out)
    }

    /// Whether this leader's having no record of `b` proves that there is none [Settled, Knows]:
    /// it leads in the term `b` began in or later, has applied every entry up to one of its own
    /// term, and skipped nothing of the database.
    fn knows(&self, b: &Branch, db: u64) -> bool {
        let late = self.leading.is_some_and(|t| t >= b.term);
        late && self.serves() && !self.parked.contains(&db)
    }

    /// The open transaction that is `b`, if this leader began it.
    fn open_part(&self, b: &Branch) -> Option<TxnId> {
        let ours = self.leading == Some(b.term) && self.engine.is_open(b.id);
        ours.then_some(b.id)
    }

    /// Whether nobody asked the part `b` to prepare yet, or it has to wait before it does.
    pub fn is_open_part(&self, b: &Branch) -> bool {
        self.open_part(b).is_some()
    }

    /// Takes a message from another group.
    pub fn receive_message<D: LogDisk, C: Ciphers, H: Host>(
        &mut self,
        m: Message,
        node: &mut Node<D, C>,
        host: &mut H,
    ) {
        if m.to.group != self.group || !self.serves() {
            return;
        }
        let b = m.to;
        match m.say {
            Say::Prepare(_) | Say::Status => self.vote(m, node, host),
            Say::Yes(ts) => {
                let d = self.spread.deciding.get_mut(&b);
                let of = |d: &mut Deciding| d.others.iter().position(|o| o.branch == m.from);
                if let Some((d, at)) = d.and_then(|d| of(d).map(|at| (d, at))) {
                    d.others[at].yes = Some(ts);
                    self.spread.stirred.push(b);
                }
            }
            Say::No(why) => {
                if let Some(d) = self.spread.deciding.get_mut(&b) {
                    d.refused = d.refused.or(Some(why));
                    self.spread.stirred.push(b);
                }
            }
            Say::Commit(ts) => match self.engine.standing(&b) {
                Standing::Prepared(_) => self.conclude(b, Some(ts), vec![], node, host),
                // It has committed here before [AckLogged, AckTerm].
                Standing::None if self.knows(&b, m.db) => {
                    self.spread.say(m.from, b, m.db, Say::Ack);
                }
                _ => {}
            },
            Say::Abort => match self.engine.standing(&b) {
                Standing::Prepared(_) => self.conclude(b, None, vec![], node, host),
                Standing::None => {
                    if let Some(id) = self.open_part(&b) {
                        let _ = self.engine.rollback(id);
                    }
                }
                _ => {}
            },
            Say::Ack => {
                if let Some((left, _)) = self.spread.telling.get_mut(&b) {
                    left.retain(|o| *o != m.from);
                    if left.is_empty() {
                        self.spread.telling.remove(&b);
                        self.engine.release_outcome(&b);
                    }
                }
            }
            Say::Inquire => match self.engine.standing(&b) {
                Standing::Decided(Some(ts)) => {
                    self.spread.say(m.from, b, m.db, Say::Commit(ts));
                }
                // Open or on its way: silent [SilentK].
                Standing::None if self.open_part(&b).is_none() && self.knows(&b, m.db) => {
                    self.spread.say(m.from, b, m.db, Say::Abort);
                }
                _ => {}
            },
        }
    }

    /// Answers whether the part `m.to` is prepared, and prepares it if asked to.
    fn vote<D: LogDisk, C: Ciphers, H: Host>(
        &mut self,
        m: Message,
        node: &mut Node<D, C>,
        host: &mut H,
    ) {
        let b = m.to;
        let gone = Some(TxnError::SerializationFailure);
        let failed = self.why_failed(&b);
        let no = match self.engine.standing(&b) {
            Standing::Prepared(ts) if !self.spread.is_logging(&b) => {
                self.spread.say(m.from, b, m.db, Say::Yes(ts));
                None
            }
            Standing::None => match self.open_part(&b) {
                Some(_) if self.is_early(&m) => None,
                // The write is missing, whatever else the part would say.
                Some(id) if failed.is_some() => {
                    let _ = self.engine.rollback(id);
                    failed
                }
                Some(id) if m.say != Say::Status && self.waits(id, &m) => None,
                Some(id) if m.say != Say::Status => {
                    let parts = TxnParts {
                        branch: b,
                        decider: m.from,
                        others: vec![],
                    };
                    match self.prepare_part(id, m.db, parts, node, host) {
                        Ok(true) => None,
                        // Its session does not know that it is not what it was.
                        Ok(false) | Err(TxnError::NoSuchTxn) => gone,
                        Err(e) => Some(e),
                    }
                }
                // Having said no it must never prepare [NoEndsBranch].
                Some(id) => {
                    let _ = self.engine.rollback(id);
                    gone
                }
                None => gone.filter(|_| self.knows(&b, m.db)),
            },
            // On its way to the log: silent [SilentInLog].
            _ => None,
        };
        if let Some(why) = no {
            self.spread.say(m.from, b, m.db, Say::No(why));
        }
    }

    /// Logs the outcome of `b`, prepared here, unless one is on its way. `others` are to be told.
    fn conclude<D: LogDisk, C: Ciphers, H: Host>(
        &mut self,
        b: Branch,
        commit_ts: Option<Timestamp>,
        others: Vec<Branch>,
        node: &mut Node<D, C>,
        host: &mut H,
    ) {
        if self.spread.is_logging(&b) {
            return;
        }
        let Some((prepared_at, p)) = self.engine.prepared(&b) else {
            return;
        };
        let db = db_of(super::prepared::first_key(p));
        let ack = commit_ts
            .filter(|_| p.decider != b)
            .map(|_| (p.decider, db));
        let o = Outcome {
            branch: b,
            db,
            prepared_at,
            commit_ts,
            others,
            keep_from: 0,
        };
        // Refused by the log: the next `pursue`, or the next message, tries again.
        if let Some(id) = self.log_outcome(o, node, host) {
            self.spread.concluding.insert(b);
            self.spread.logging.insert(id, Logging { branch: b, ack });
        }
    }
}
