//! Transactions at SERIALIZABLE with parts in several groups, as a session runs them: every part at the
//! snapshot of the first, rolled back whole at the first error, committed where it wrote first.

#![allow(dead_code)]

use std::ops::Bound;

use pscale_clock::Timestamp;
use pscale_txn::{Branch, Insert, Memory, TxnId};

use crate::groups::*;
use crate::three::*;

pub const SER: Isolation = Isolation::Serializable;

/// A row as a transaction saw it: its group, its key, and what it held.
pub type Seen = (usize, u8, Option<u8>);

pub struct Session {
    pub number: u64,
    pub level: Isolation,
    pub read_only: bool,
    pub parts: Vec<Option<Branch>>,
    pub snapshot: Option<Timestamp>,
    pub seen: Vec<Seen>,
    /// The groups it wrote in, the first first, and its writes.
    pub wrote: Vec<usize>,
    pub writes: Vec<Seen>,
    /// It failed before its commit was asked for.
    pub failed: Option<TxnError>,
    pub asked: Option<Branch>,
    /// It had nothing to commit in any log.
    pub empty: bool,
}

/// Done, or none to ask again after the next step.
type Did<T> = Result<Option<T>, TxnError>;

impl Session {
    pub fn new(number: u64, groups: usize) -> Self {
        Self::at(SER, number, groups)
    }

    pub fn at(level: Isolation, number: u64, groups: usize) -> Self {
        Session {
            number,
            level,
            read_only: false,
            parts: vec![None; groups],
            snapshot: None,
            seen: vec![],
            wrote: vec![],
            writes: vec![],
            failed: None,
            asked: None,
            empty: false,
        }
    }

    /// Its part in group `g`, begun if there is none.
    pub fn part(&mut self, s: &mut Groups, g: usize) -> Did<TxnId> {
        if let Some(b) = self.parts[g] {
            return Ok(Some(b.id));
        }
        if !s.kept.contains(&name(self.number)) {
            s.kept.push(name(self.number));
        }
        let mut o = BeginOptions::new(self.level);
        (o.spread, o.read_only) = (Some(DB), self.read_only);
        if s.leader(g).is_none() {
            return Ok(None);
        }
        let r = s.rep(g);
        let (id, b) = r.begin_part(name(self.number), o).expect("serves");
        self.parts[g] = Some(b);
        let e = r.engine().expect("serves");
        match self.snapshot {
            None => self.snapshot = Some(e.view(id)?.ts()),
            Some(ts) => assert_eq!(e.snapshot_at(id, DB, ts)?, Memory::Has(())),
        }
        Ok(Some(id))
    }

    /// `f` in group `g`. An error ends the transaction.
    pub fn on<T>(
        &mut self,
        s: &mut Groups,
        g: usize,
        f: impl FnOnce(&mut pscale_txn::Engine, TxnId) -> Result<Step<T>, TxnError>,
    ) -> Did<T> {
        let r = self.part(s, g).and_then(|id| {
            let Some(id) = id else {
                return Ok(None);
            };
            let ours = self.parts[g].expect("begun");
            if s.leader(g).is_none() || s.rep(g).branch(id) != Some(ours) {
                return Err(TxnError::NoSuchTxn);
            }
            f(s.rep(g).engine().expect("serves"), id).map(Step::done)
        });
        if let Err(e) = r {
            self.failed = Some(e);
            self.rollback(s);
        }
        r
    }

    /// Reads key `k` of group `g`.
    pub fn read(&mut self, s: &mut Groups, g: usize, k: u8) -> Did<Option<u8>> {
        let read = |e: &mut pscale_txn::Engine, id| {
            let r = e.read(id, &key(k))?;
            Ok(r.map(|v| v.has().expect("no files").map(|v| v[0])))
        };
        let r = self.on(s, g, read);
        if let Ok(Some(v)) = r
            && !self.writes.iter().any(|w| (w.0, w.1) == (g, k))
        {
            self.seen.push((g, k, v));
        }
        r
    }

    /// Reads the keys from `from` to before `to` of group `g`, those without a row too.
    pub fn scan(&mut self, s: &mut Groups, g: usize, from: u8, to: u8) -> Did<Vec<(u8, u8)>> {
        let r = self.on(s, g, |e, id| {
            let mut rows = vec![];
            let (a, b) = (key(from), key(to));
            let r = e.scan(id, Bound::Included(&a), Bound::Excluded(&b), |k, v| {
                rows.push((k[8], v[0]));
                std::ops::ControlFlow::Continue(())
            })?;
            Ok(r.map(|_| rows))
        });
        if let Ok(Some(rows)) = &r {
            for k in from..to {
                if !self.writes.iter().any(|w| (w.0, w.1) == (g, k)) {
                    let v = rows.iter().find(|r| r.0 == k).map(|r| r.1);
                    self.seen.push((g, k, v));
                }
            }
        }
        r
    }

    pub fn write(&mut self, s: &mut Groups, g: usize, k: u8, v: Option<u8>) -> Did<()> {
        let r = self.on(s, g, |e, id| {
            e.write(id, &key(k), v.as_ref().map(std::slice::from_ref), true)
        });
        if let Ok(Some(())) = r {
            if !self.wrote.contains(&g) {
                self.wrote.push(g);
            }
            self.writes.retain(|w| (w.0, w.1) != (g, k));
            self.writes.push((g, k, v));
        }
        r
    }

    /// Inserts key `k` of group `g` and takes that back: whether it was free.
    pub fn try_key(&mut self, s: &mut Groups, g: usize, k: u8) -> Did<bool> {
        let r = self.on(s, g, |e, id| {
            let before = e.savepoint(id)?;
            let r = e.insert_unique(id, &key(k), &[0], None)?;
            if !matches!(r, Step::Wait(_)) {
                e.rollback_to(id, before)?;
            }
            Ok(r.map(|m| m.has().expect("no files") == Insert::Inserted))
        });
        if r == Ok(Some(true)) && !self.writes.iter().any(|w| (w.0, w.1) == (g, k)) {
            self.seen.push((g, k, None));
        }
        r
    }

    pub fn rollback(&mut self, s: &mut Groups) {
        for (g, b) in self.parts.iter().enumerate() {
            if let Some(b) = b
                && s.leader(g).is_some()
                && s.rep(g).branch(b.id) == Some(*b)
            {
                let _ = s.rep(g).engine().expect("serves").rollback(b.id);
            }
        }
    }

    /// `COMMIT`: whether it is asked for now or over, else to be called after the next step.
    pub fn commit(&mut self, s: &mut Groups) -> bool {
        if self.asked.is_some() || self.failed.is_some() || self.empty {
            return true;
        }
        let Some(&first) = self.wrote.first() else {
            // It is as if at its snapshot.
            self.empty = true;
            self.rollback(s);
            return true;
        };
        let decider = self.parts[first].expect("it wrote there");
        let lost = |s: &mut Groups, g: usize, b: &Branch| {
            s.leader(g).is_none() || s.rep(g).branch(b.id) != Some(*b)
        };
        let parts = self.parts.iter().enumerate();
        if parts
            .filter_map(|(g, b)| Some((g, (*b)?)))
            .any(|(g, b)| lost(s, g, &b))
        {
            self.failed = Some(TxnError::NoSuchTxn);
            self.rollback(s);
            return true;
        }
        let mut parts = vec![decider];
        // Below SERIALIZABLE who only read is no part.
        let others = (0..self.parts.len()).filter(|g| *g != first);
        let others = others.filter(|g| self.level == SER || self.wrote.contains(g));
        parts.extend(others.filter_map(|g| self.parts[g]));
        let e = s.rep(first).engine().unwrap();
        if e.meets_doubt(decider.id, parts.len() > 1) {
            return false;
        }
        match s.commit(first, &parts) {
            Ok(_) => self.asked = Some(decider),
            Err(e) => self.failed = Some(e),
        }
        self.rest(s);
        true
    }

    /// Ends the parts that are not asked, of one below SERIALIZABLE.
    fn rest(&mut self, s: &mut Groups) {
        for g in 0..self.parts.len() {
            if self.level != SER
                && !self.wrote.contains(&g)
                && let Some(b) = self.parts[g]
                && s.leader(g).is_some()
                && s.rep(g).branch(b.id) == Some(b)
            {
                let _ = s.rep(g).engine().unwrap().rollback(b.id);
            }
        }
    }

    /// How it ended, if it did.
    pub fn end(&self, s: &Groups) -> Option<End> {
        if self.empty {
            return Some(End::Committed);
        }
        let failed = self.failed.map(End::Aborted);
        failed.or_else(|| s.end(self.asked?))
    }
}

/// Every version of key `k` in group `g`, oldest first, as its leader has them.
pub fn versions(s: &mut Groups, g: usize, k: u8) -> Vec<(Timestamp, Option<u8>)> {
    let r = s.rep(g);
    let (mut ts, mut all) = (Timestamp::ZERO, vec![]);
    while let Some(next) = r.memory().first_after(&key(k), ts) {
        ts = next;
        all.push((ts, r.memory().get(&key(k), ts).unwrap().value.map(|v| v[0])));
    }
    all
}
