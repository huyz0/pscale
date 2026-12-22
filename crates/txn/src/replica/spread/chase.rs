//! Deadlocks across groups (decision OQ-68): the leader where a transaction waits asks, group by
//! group, whom those in its way wait for, and once that leads back to it, asks them all again.
//! `model/GroupDeadlock.tla` is the same protocol; the names of its rules are in brackets.
//!
//! Everything asked may stay without an answer: a round that leads nowhere is followed by another,
//! ever later, for as long as the wait lasts.

use std::collections::BTreeMap;
use std::time::Duration;

use pscale_sim::SimTime;

use super::super::Replica;
use super::super::message::{Place, Probe, Seek, Seeker, TxnName, Way};
use super::questions::Questions;
use crate::engine::Behind;
use crate::{Branch, TxnError, TxnId};

/// How long the first round has.
const ROUND: Duration = Duration::from_millis(500);
/// How long any has at most.
const LAST_ROUND: Duration = Duration::from_secs(60);
/// How many transactions one search keeps, and all of a leader's.
const MAX_SEEN: usize = 1_000;
const MAX_ALL_SEEN: usize = 65_536;
/// How many waits an answer names.
const MAX_WAITS: usize = 10_000;
/// How many locks and waits are gone through from one look to the next, for questions of others and
/// rounds of its own: more is left for later.
const MAX_WORK: usize = 10_000;
/// How long a cycle is asked about at most, and so how long a promise lasts.
const MAX_ASKS: Duration = Duration::from_secs(4);

/// A wait that has lasted, and what is found out about it.
#[derive(Debug)]
struct Search {
    name: TxnName,
    /// The number of the wait.
    wait: u32,
    round: u64,
    /// When the next round begins, and how long after this one did.
    next: SimTime,
    takes: Duration,
    /// Whom it reached: through whom, and how that one waits for it.
    seen: BTreeMap<TxnName, (TxnName, Way)>,
    /// The cycle, once found, and how much of it, from its own way on, is known to be there still.
    asks: Vec<Way>,
    granted: usize,
    /// How long it asks at most, and until when: no promise to it ends before.
    lasts: Duration,
    until: SimTime,
}

impl Search {
    fn asks(&self, now: SimTime) -> bool {
        !self.asks.is_empty() && now < self.until
    }

    /// Nothing more comes of this round.
    fn give_up(&mut self) {
        self.seen.clear();
        self.asks.clear();
    }

    /// The ways from its transaction round to it again: `last` leads there from `from`.
    fn cycle(&self, from: TxnName, last: Way) -> Vec<Way> {
        let (mut ways, mut at) = (vec![last], from);
        while at != self.name {
            let (before, way) = &self.seen[&at];
            ways.push(way.clone());
            at = *before;
        }
        ways.reverse();
        ways
    }
}

/// Whom one that waits here waits for: those reached, and the ways to those that may wait elsewhere.
struct Walked {
    id: TxnId,
    behind: Behind,
    ways: Vec<(TxnName, Way)>,
}

#[derive(Debug, Default)]
pub(super) struct Chase {
    searches: BTreeMap<TxnId, Search>,
    /// How much they have seen in all, or had at the last look.
    seen: usize,
    rounds: u64,
    /// Who said that it will not be the victim, and until when that holds: whoever it told so may be.
    promised: BTreeMap<TxnId, SimTime>,
    /// The waits of those that said so and close a cycle here: looked at again after that.
    later: BTreeMap<TxnId, u32>,
    /// Questions not answered yet, and what was gone through since the last look.
    questions: Questions,
    work: usize,
    out: Vec<Probe>,
    victims: Vec<TxnId>,
}

impl Replica {
    /// Called when a waiter's `deadlock_timeout` expires, in place of
    /// [`crate::Engine::check_deadlock`]. If its wait closes a cycle in this group it fails with
    /// `40P01`; one through other groups is looked for from now on, and told by
    /// [`Replica::take_deadlocked`]. A transaction waits in one group at a time.
    ///
    /// While it may not be the victim, since another was told so, a cycle in this group is told by
    /// [`Replica::take_deadlocked`] too, if it is there still.
    pub fn check_deadlock(&mut self, id: TxnId) -> Result<(), TxnError> {
        self.look_at(id, &mut 0)
    }

    fn look_at(&mut self, id: TxnId, work: &mut usize) -> Result<(), TxnError> {
        let Some(wait) = self.engine.wait_of(id) else {
            return Ok(());
        };
        if self.engine.behind(id, false, work).back {
            let chase = &mut self.spread.chase;
            let promised = chase.promised.get(&id);
            if promised.is_some_and(|until| self.engine.time() < *until) {
                // The victim it was promised to may break this cycle too.
                chase.later.insert(id, wait);
                return Ok(());
            }
            self.engine.fail_deadlock(id);
            return Err(TxnError::Deadlock);
        }
        let Some(name) = self.spread.name_of(id) else {
            return Ok(());
        };
        let s = Search {
            name,
            wait,
            round: 0,
            next: self.engine.time(),
            takes: ROUND,
            seen: BTreeMap::new(),
            asks: vec![],
            granted: 0,
            lasts: ROUND,
            until: SimTime::ZERO,
        };
        let known = self.spread.chase.searches.get(&id);
        if known.is_none_or(|k| k.wait != wait) {
            self.spread.chase.searches.insert(id, s);
            self.begin_round(id, work);
        }
        Ok(())
    }

    /// Transactions that failed with `40P01` since the last call: victims of deadlocks over groups.
    pub fn take_deadlocked(&mut self) -> Vec<TxnId> {
        std::mem::take(&mut self.spread.chase.victims)
    }

    /// Probes to send since the last call: each to every group's leader that [`Probe::to`] names.
    pub fn take_probes(&mut self) -> Vec<Probe> {
        std::mem::take(&mut self.spread.chase.out)
    }

    /// Takes a probe from another group, or this one.
    pub fn receive_probe(&mut self, p: Probe) {
        if !self.serves() {
            return;
        }
        let Probe { to, from, seek } = p;
        match (to, seek) {
            (Place::Txn(who), Seek::Whom) => {
                // One about a transaction that has no part here costs nothing.
                if self.spread.names.contains_key(&who) {
                    self.spread.chase.questions.push(who, from);
                    self.answer_questions(MAX_WORK);
                }
            }
            (Place::Part(b), Seek::Waits(who, ends)) if self.leads(&b) => {
                self.learn(b.id, from.round, who, ends);
            }
            (Place::Part(b), Seek::Still(at, way, lasts)) if self.leads(&b) => {
                if self.grants(from.name, &way, lasts.min(MAX_ASKS)) {
                    let to = Place::Part(from.part);
                    let seek = Seek::Granted(at);
                    self.spread.chase.out.push(Probe { to, from, seek });
                }
            }
            (Place::Part(b), Seek::Granted(at)) if self.leads(&b) => {
                self.granted(b.id, from.round, at);
            }
            _ => {}
        }
    }

    fn leads(&self, b: &Branch) -> bool {
        b.group == self.group && self.leading == Some(b.term)
    }

    /// Whom `id` waits for in the end, of those that may wait elsewhere.
    fn ways(&self, id: TxnId, b: &Behind) -> Vec<(TxnName, Way)> {
        let Some(part) = self.branch(id) else {
            return vec![];
        };
        let ends = b.ends.iter().filter(|last| self.engine.is_open(**last));
        let named = ends.filter_map(|last| {
            let name = self.spread.name_of(*last)?;
            let chain = self.engine.way(b, *last);
            Some((name, Way { part, chain }))
        });
        let mut waits = 0;
        let bounded = named.take_while(|(_, w)| {
            waits += w.chain.waits.len();
            waits <= MAX_WAITS
        });
        bounded.take(MAX_SEEN).collect()
    }

    fn begin_round(&mut self, id: TxnId, work: &mut usize) {
        let behind = self.engine.behind(id, false, work);
        // One that leads back here is not for this search to find.
        let ways = if behind.back {
            vec![]
        } else {
            self.ways(id, &behind)
        };
        let chase = &mut self.spread.chase;
        let Some(s) = chase.searches.get_mut(&id) else {
            return;
        };
        chase.rounds += 1;
        if !s.asks.is_empty() {
            // Not all said yes in time: the way round may be a long one.
            s.lasts = (s.lasts * 2).min(MAX_ASKS);
        }
        s.give_up();
        s.round = chase.rounds;
        s.next = self.engine.time() + s.takes;
        s.takes = (s.takes * 2).min(LAST_ROUND);
        let (name, round) = (s.name, s.round);
        self.learn(id, round, name, ways);
    }

    /// Answers questions, until so much was gone through since the last look. All about one
    /// transaction are answered from one walk, or as many as [`MAX_WORK`] waits are enough for.
    fn answer_questions(&mut self, most: usize) {
        while self.spread.chase.work < most {
            let Some(who) = self.spread.chase.questions.whom() else {
                break;
            };
            let mut work = 0;
            let walked = self.walk(who, &mut work);
            let mut told = 0;
            while told < MAX_WORK {
                let Some(from) = self.spread.chase.questions.take(who) else {
                    break;
                };
                told += 1;
                let ways = walked.as_ref().map(|w| self.ways_for(from.name, w));
                let Some(ways) = ways.filter(|w| !w.is_empty()) else {
                    continue;
                };
                told += ways.iter().map(|(_, w)| w.chain.waits.len()).sum::<usize>();
                let (to, seek) = (Place::Part(from.part), Seek::Waits(who, ways));
                self.spread.chase.out.push(Probe { to, from, seek });
            }
            self.spread.chase.work += work + told;
        }
    }

    /// What `seeker` is told. It may wait in this group too: the way back leads to it, not past it.
    fn ways_for(&self, seeker: TxnName, w: &Walked) -> Vec<(TxnName, Way)> {
        let ids = self.spread.names.get(&seeker).map(|(_, ids)| ids);
        let mut ids = ids.into_iter().flatten();
        let here = ids.find(|s| w.behind.from.contains_key(s));
        match (here, self.branch(w.id)) {
            (Some(s), Some(part)) => {
                let chain = self.engine.way(&w.behind, *s);
                vec![(seeker, Way { part, chain })]
            }
            _ => w.ways.clone(),
        }
    }

    /// The part of `who` that waits here, if one does, and whom for.
    fn walk(&self, who: TxnName, work: &mut usize) -> Option<Walked> {
        let (_, ids) = self.spread.names.get(&who)?;
        let mut waits = ids.iter().filter(|id| self.engine.wait_of(**id).is_some());
        let id = *waits.next()?;
        let behind = self.engine.behind(id, true, work);
        let ways = self.ways(id, &behind);
        Some(Walked { id, behind, ways })
    }

    /// `who`, which `id`'s search reached, waits for `ends`: goes on from those (`Look`, `Found`).
    fn learn(&mut self, id: TxnId, round: u64, who: TxnName, ends: Vec<(TxnName, Way)>) {
        let Some(part) = self.branch(id) else {
            return;
        };
        let chase = &mut self.spread.chase;
        let Some(s) = chase.searches.get_mut(&id).filter(|s| s.round == round) else {
            return;
        };
        if !s.asks.is_empty() || (who != s.name && !s.seen.contains_key(&who)) {
            return;
        }
        let from = Seeker {
            name: s.name,
            part,
            round,
        };
        for (name, way) in ends {
            if name == s.name {
                let ways = s.cycle(who, way);
                self.ask_again(id, from, ways);
                return;
            }
            let room = chase.seen < MAX_ALL_SEEN && s.seen.len() < MAX_SEEN;
            if room && !s.seen.contains_key(&name) {
                chase.seen += 1;
                s.seen.insert(name, (who, way));
                let (to, seek) = (Place::Txn(name), Seek::Whom);
                chase.out.push(Probe { to, from, seek });
            }
        }
    }

    /// `ways` lead from `id` back to it, each seen at a time of its own. They are all there now if
    /// each is there still (`LookTwice`). The seeker's own is looked at first (`OwnToo`), and each
    /// other only once the one before is known to be there (`InOrder`): whom that waits for has not run
    /// since it was seen, and so holds what it held.
    fn ask_again(&mut self, id: TxnId, from: Seeker, ways: Vec<Way>) {
        let lasts = self.spread.chase.searches.get(&id).map(|s| s.lasts);
        let own = self.grants(from.name, &ways[0], lasts.unwrap_or(ROUND));
        let now = self.engine.time();
        let chase = &mut self.spread.chase;
        let Some(s) = chase.searches.get_mut(&id) else {
            return;
        };
        let promised = chase.promised.get(&id).filter(|until| now < **until);
        if let Some(until) = promised {
            s.next = s.next.min(*until);
        }
        if !own || promised.is_some() {
            s.give_up();
            return;
        }
        (s.asks, s.granted, s.until) = (ways, 0, now + s.lasts);
        self.granted(id, from.round, 0);
    }

    /// Whether all in `way` still wait as they were seen to (`SameWait`), and none is about to be the
    /// victim itself: two may close the same cycle at once. One that asks as well yields to a
    /// lower name (`Grants`, `Yields`);
    /// one that does not will not begin to while the other may ask (`Promise`).
    fn grants(&mut self, to: TxnName, way: &Way, lasts: Duration) -> bool {
        if !self.engine.still_waits(&way.chain) {
            return false;
        }
        let (chase, named) = (&mut self.spread.chase, &self.spread.named);
        let searches = &mut chase.searches;
        let ids = || way.chain.waits.iter().map(|(id, _)| id);
        let now = self.engine.time();
        let asks = |s: &&Search| s.asks(now) && s.name != to;
        let mut others = ids().filter_map(|id| searches.get(id)).filter(asks);
        if others.any(|s| s.name < to) {
            return false;
        }
        let until = now + lasts;
        for id in ids() {
            let s = searches.get_mut(id);
            if let Some(s) = s.filter(|s| s.asks(now) && s.name != to) {
                s.give_up();
            }
            if named.get(id) != Some(&to) {
                let promised = chase.promised.entry(*id).or_insert(until);
                *promised = until.max(*promised);
            }
        }
        true
    }

    /// The `at`th way of `id`'s cycle is there still: asks for the next, and fails once all are.
    fn granted(&mut self, id: TxnId, round: u64, at: usize) {
        let Some(part) = self.branch(id) else {
            return;
        };
        let now = self.engine.time();
        let chase = &mut self.spread.chase;
        let Some(s) = chase.searches.get_mut(&id).filter(|s| s.round == round) else {
            return;
        };
        if !s.asks(now) || at != s.granted {
            return;
        }
        s.granted += 1;
        if let Some(way) = s.asks.get(s.granted) {
            let (to, seek) = (
                Place::Part(way.part),
                Seek::Still(s.granted, way.clone(), s.lasts),
            );
            let from = Seeker {
                name: s.name,
                part,
                round,
            };
            chase.out.push(Probe { to, from, seek });
        } else if self.engine.still_waits(&s.asks[0].chain) {
            chase.searches.remove(&id);
            chase.victims.push(id);
            self.engine.fail_deadlock(id);
        }
    }

    /// Looks again at the waits that close a cycle here, once nothing is promised for them: at one,
    /// and more for part of a look's time.
    fn look_later(&mut self) {
        let chase = &self.spread.chase;
        let due = chase.later.iter();
        let due = due.filter(|(id, _)| !chase.promised.contains_key(id));
        let due: Vec<_> = due.map(|(id, wait)| (*id, *wait)).collect();
        let mut work = 0;
        for (id, wait) in due {
            self.spread.chase.later.remove(&id);
            let same = self.engine.wait_of(id) == Some(wait);
            if same && self.look_at(id, &mut work).is_err() {
                self.spread.chase.victims.push(id);
            }
            if work >= MAX_WORK / 4 {
                break;
            }
        }
        self.spread.chase.work = work;
    }

    /// Ends the searches of waits that are over, and begins the rounds that are due, the longest due
    /// first, as many as [`MAX_WORK`] allows.
    pub(super) fn go_on_chasing(&mut self) {
        let (now, engine) = (self.engine.time(), &self.engine);
        let searches = &mut self.spread.chase.searches;
        searches.retain(|id, s| engine.wait_of(*id) == Some(s.wait));
        self.spread.chase.promised.retain(|_, until| now < *until);
        self.spread.chase.seen = searches.values().map(|s| s.seen.len()).sum();
        self.look_later();
        let searches = &self.spread.chase.searches;
        let due = searches.iter().filter(|(_, s)| now >= s.next);
        let mut due: Vec<_> = due.map(|(id, s)| (s.next, *id)).collect();
        due.sort_unstable();
        // The rest of the last look's questions first, but not all of the time for them.
        self.answer_questions(MAX_WORK / 2);
        let mut work = self.spread.chase.work;
        for (begun, (_, id)) in due.into_iter().enumerate() {
            // One at least, whatever others ask.
            if begun > 0 && work >= MAX_WORK {
                break;
            }
            self.begin_round(id, &mut work);
        }
        self.spread.chase.work = work;
        self.answer_questions(MAX_WORK);
    }
}
