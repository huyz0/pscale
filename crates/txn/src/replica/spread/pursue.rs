//! What time, the log or a silence brings a transaction over several groups: its outcome, a
//! question sent again, the end of a part nobody names.

use std::collections::BTreeSet;
use std::collections::btree_map::Entry;
use std::time::Duration;

use pscale_clock::Timestamp;
use pscale_sim::{LogDisk, SimTime};
use pscale_txlog::{Ciphers, Host, Node};

use super::{Deciding, Other};
use crate::replica::message::{Message, Say};
use crate::replica::prepared::first_key;
use crate::replica::{Replica, db_of};
use crate::{Branch, Standing, TxnError, TxnId};

/// How long an answer is waited for before the question is sent again.
const RESEND: Duration = Duration::from_millis(500);
/// How often it looks for who is silent, or no longer named.
const LOOK: Duration = Duration::from_millis(100);

impl Replica {
    /// Goes on with what the log, the clock or a silence allows: to be called after
    /// [`Replica::observe`], and at least every tick while a transaction is open.
    pub fn pursue<D: LogDisk, C: Ciphers, H: Host>(&mut self, node: &mut Node<D, C>, host: &mut H) {
        self.spread.shows = None;
        // What is in the log is so, lease or not.
        let logged = self.take_prepared();
        for (id, _) in logged {
            // One of another group's decision, or an outcome of this one's.
            if let Some(l) = self.spread.logged(id) {
                if let Some((decider, db)) = l.ack {
                    self.spread.say(decider, l.branch, db, Say::Ack);
                }
                self.spread.news.push(l.branch);
                self.concluded(l.branch);
            } else {
                self.voted(id);
            }
        }
        if !self.serves() {
            return;
        }
        if !self.spread.adopted {
            self.adopt();
            self.spread.adopted = true;
            self.spread.looked = None;
        }
        self.ask_held(node, host);
        let now = self.engine.time();
        let looks = (self.spread.looked).is_none_or(|at| now.since(at) >= LOOK);
        let mut which = std::mem::take(&mut self.spread.stirred);
        if looks {
            which = self.spread.deciding.keys().copied().collect();
        }
        which.sort_unstable();
        which.dedup();
        self.decide(&which, node, host);
        let news = std::mem::take(&mut self.spread.news);
        if looks {
            self.tell_all();
        } else {
            news.iter().for_each(|b| self.tell(b));
        }
        if looks {
            self.spread.looked = Some(now);
            self.inquire();
            self.drop_unnamed();
            self.go_on_chasing();
        }
    }

    /// The prepare of `id` is durable: whoever decides hears so without asking again.
    fn voted(&mut self, id: TxnId) {
        let Some((_, p)) = self.branch(id).and_then(|b| self.engine.prepared(&b)) else {
            return;
        };
        if p.decider == p.branch {
            self.spread.stirred.push(p.branch);
        } else {
            let (to, from, ts) = (p.decider, p.branch, p.ts);
            let db = db_of(first_key(p));
            self.spread.say(to, from, db, Say::Yes(ts));
        }
    }

    /// The outcome of `b` is in the log and applied.
    fn concluded(&mut self, b: Branch) {
        let Some(d) = self.spread.deciding.remove(&b) else {
            return;
        };
        match d.outcome {
            // An abort needs no record: whoever asks later is told so for want of one.
            Some(None) => {
                // A group that did not answer in time gives no reason.
                let why = d.refused.unwrap_or(TxnError::SerializationFailure);
                self.failed.extend(d.client.then_some((d.id, why)));
                let others: Vec<Branch> = d.others.iter().map(|o| o.branch).collect();
                self.abort_others(b, d.db, &others);
            }
            // The client may have to wait for the clocks still.
            _ if d.client => {
                self.spread.deciding.insert(b, d);
            }
            _ => {}
        }
    }

    /// Prepares that an earlier leader coordinated, and which this group decides.
    fn adopt(&mut self) {
        let now = self.engine.time();
        let deciding = &mut self.spread.deciding;
        for (_, p) in self.engine.in_doubt() {
            if p.decider != p.branch || deciding.contains_key(&p.branch) {
                continue;
            }
            let d = Deciding {
                id: p.branch.id,
                db: db_of(first_key(p)),
                others: p
                    .others
                    .iter()
                    .map(|o| Other {
                        branch: *o,
                        writes: 0,
                        yes: None,
                    })
                    .collect(),
                client: false,
                ours: false,
                refused: None,
                outcome: None,
                since: now,
                asked: SimTime::ZERO,
            };
            deciding.insert(p.branch, d);
        }
    }

    /// Goes on with `which` of those decided here.
    fn decide<D: LogDisk, C: Ciphers, H: Host>(
        &mut self,
        which: &[Branch],
        node: &mut Node<D, C>,
        host: &mut H,
    ) {
        let now = self.engine.time();
        let timeout = self.engine.participant_timeout();
        let mut conclude = Vec::new();
        let mut ended = Vec::new();
        for b in which {
            let Some(d) = self.spread.deciding.get_mut(b) else {
                continue;
            };
            let own = match self.engine.standing(b) {
                Standing::Prepared(ts) => Some(ts),
                Standing::Preparing => None,
                // The log refused the prepare, and the client heard; or the outcome is logged.
                _ if d.outcome.is_none() => {
                    ended.push(*b);
                    continue;
                }
                _ => None,
            };
            if let (Some(own), None) = (own, d.outcome) {
                let all: Option<Timestamp> =
                    (d.others.iter()).try_fold(own, |max, o| o.yes.map(|ts| max.max(ts)));
                let late = d.ours && now.since(d.since) > timeout;
                d.outcome = match all {
                    Some(ts) => Some(Some(ts)),
                    None if d.refused.is_some() || late => Some(None),
                    None => None,
                };
            }
            match d.outcome {
                // Every part is durably prepared: it is committed.
                Some(Some(ts)) if d.client && self.engine.is_past(ts) => {
                    d.client = false;
                    self.acked.push(d.id);
                    if own.is_none() {
                        ended.push(*b);
                    }
                }
                None if now.since(d.asked) >= RESEND => {
                    d.asked = now;
                    for o in d.others.iter().filter(|o| o.yes.is_none()) {
                        self.spread.out.push(Message {
                            to: o.branch,
                            from: *b,
                            db: d.db,
                            say: match d.ours {
                                true => Say::Prepare(o.writes),
                                false => Say::Status,
                            },
                        });
                    }
                }
                _ => {}
            }
            if let (true, Some(Some(ts))) = (d.client, d.outcome) {
                // The clock says when.
                self.spread.stirred.push(*b);
                self.spread.shows = self.spread.shows.into_iter().chain([ts]).min();
            }
            if let (Some(ts), Some(_)) = (d.outcome, own) {
                let keep = ts.map_or(vec![], |_| d.others.iter().map(|o| o.branch).collect());
                conclude.push((*b, ts, keep));
            }
        }
        for b in ended {
            if let Some(d) = self.spread.deciding.remove(&b)
                && d.outcome.is_none()
            {
                let others: Vec<Branch> = d.others.iter().map(|o| o.branch).collect();
                self.abort_others(b, d.db, &others);
            }
        }
        for (b, ts, others) in conclude {
            self.conclude(b, ts, others, node, host);
            if !self.spread.is_logging(&b) {
                self.spread.stirred.push(b);
            }
        }
    }

    /// Tells the other parts of what committed here, until each says that it logged it.
    fn tell_all(&mut self) {
        let kept: Vec<_> = (self.engine.kept_outcomes().map(|(_, o)| o.branch)).collect();
        kept.iter().for_each(|b| self.tell(b));
    }

    fn tell(&mut self, b: &Branch) {
        let now = self.engine.time();
        let Some(o) = self.engine.kept_outcome(b) else {
            return;
        };
        let s = &mut self.spread;
        let left = match s.telling.entry(*b) {
            Entry::Occupied(e) => {
                let (left, told) = e.into_mut();
                if now.since(*told) < RESEND {
                    return;
                }
                *told = now;
                left
            }
            Entry::Vacant(e) => &mut e.insert((o.others.clone(), now)).0,
        };
        let say = o.commit_ts.map_or(Say::Abort, Say::Commit);
        s.out.extend(left.iter().map(|to| Message {
            to: *to,
            from: o.branch,
            db: o.db,
            say,
        }));
    }

    /// Asks the deciding group about what is prepared here and hears nothing.
    fn inquire(&mut self) {
        let now = self.engine.time();
        let s = &mut self.spread;
        let mut open = BTreeSet::new();
        for (_, p) in self.engine.in_doubt() {
            if p.decider == p.branch {
                continue;
            }
            open.insert(p.branch);
            let asked = s.asking.entry(p.branch).or_insert(now);
            if now.since(*asked) >= RESEND {
                *asked = now;
                s.out.push(Message {
                    to: p.decider,
                    from: p.branch,
                    db: db_of(first_key(p)),
                    say: Say::Inquire,
                });
            }
        }
        s.asking.retain(|b, _| open.contains(b));
    }

    /// Ends the parts whose session's node is gone, or has forgotten them.
    fn drop_unnamed(&mut self) {
        let now = self.engine.time();
        let timeout = self.engine.participant_timeout();
        let engine = &mut self.engine;
        for (heard, ids) in self.spread.names.values_mut() {
            if now.since(*heard) > timeout {
                for id in &*ids {
                    let _ = engine.is_open(*id).then(|| engine.rollback(*id));
                }
            }
            ids.retain(|id| engine.is_open(*id));
        }
        self.spread.names.retain(|_, (_, ids)| !ids.is_empty());
        self.spread.named.retain(|id, _| engine.is_open(*id));
        self.spread.arrived.retain(|b, _| engine.is_open(b.id));
        self.spread.held.retain(|b, _| engine.is_open(b.id));
    }
}
