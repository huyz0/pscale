//! What time, the log or a silence brings a transaction over several groups: its outcome, a
//! question sent again, the end of a part nobody names.

use std::collections::BTreeSet;
use std::time::Duration;

use pscale_clock::Timestamp;
use pscale_sim::{LogDisk, SimTime};
use pscale_txlog::{Ciphers, Host, Node};

use super::Deciding;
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
        // What is in the log is so, lease or not.
        let logged = self.take_prepared();
        for (id, _) in logged {
            // One of another group's decision, or an outcome of this one's.
            if let Some(l) = self.spread.logged(id) {
                if let Some((decider, db)) = l.ack {
                    self.spread.say(decider, l.branch, db, Say::Ack);
                }
                self.spread.news = true;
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
            (self.spread.adopted, self.spread.news) = (true, true);
        }
        self.decide(node, host);
        let now = self.engine.time();
        let looks = (self.spread.looked).is_none_or(|at| now.since(at) >= LOOK);
        if looks || self.spread.news {
            self.spread.news = false;
            self.tell();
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
        if p.decider != p.branch {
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
                let others: Vec<Branch> = d.others.into_keys().collect();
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
                others: p.others.iter().map(|o| (*o, None)).collect(),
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

    fn decide<D: LogDisk, C: Ciphers, H: Host>(&mut self, node: &mut Node<D, C>, host: &mut H) {
        let now = self.engine.time();
        let timeout = self.engine.participant_timeout();
        let mut conclude = Vec::new();
        let mut ended = Vec::new();
        for (b, d) in &mut self.spread.deciding {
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
                    (d.others.values()).try_fold(own, |max, ts| ts.map(|ts| max.max(ts)));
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
                    let say = if d.ours { Say::Prepare } else { Say::Status };
                    for (o, _) in d.others.iter().filter(|(_, ts)| ts.is_none()) {
                        self.spread.out.push(Message {
                            to: *o,
                            from: *b,
                            db: d.db,
                            say,
                        });
                    }
                }
                _ => {}
            }
            if let (Some(ts), Some(_)) = (d.outcome, own) {
                let keep = ts.map_or(vec![], |_| d.others.keys().copied().collect());
                conclude.push((*b, ts, keep));
            }
        }
        for b in ended {
            if let Some(d) = self.spread.deciding.remove(&b)
                && d.outcome.is_none()
            {
                let others: Vec<Branch> = d.others.into_keys().collect();
                self.abort_others(b, d.db, &others);
            }
        }
        for (b, ts, others) in conclude {
            self.conclude(b, ts, others, node, host);
        }
    }

    /// Tells the other parts of what committed here, until each says that it logged it.
    fn tell(&mut self) {
        let now = self.engine.time();
        let s = &mut self.spread;
        for (_, o) in self.engine.kept_outcomes() {
            let first = !s.telling.contains_key(&o.branch);
            let all = || (o.others.iter().copied().collect(), now);
            let (left, told) = s.telling.entry(o.branch).or_insert_with(all);
            if !first && now.since(*told) < RESEND {
                continue;
            }
            *told = now;
            let say = o.commit_ts.map_or(Say::Abort, Say::Commit);
            s.out.extend(left.iter().map(|to| Message {
                to: *to,
                from: o.branch,
                db: o.db,
                say,
            }));
        }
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
    }
}
