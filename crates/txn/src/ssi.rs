//! Postgres's serializable snapshot isolation (Ports and Grittner, VLDB
//! 2012): SIREAD locks on keys and scanned ranges, rw-antidependency edges
//! between concurrent serializable transactions, and the dangerous-structure
//! test with Postgres's commit-order and read-only rules.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use pscale_clock::Timestamp;

use crate::TxnId;

mod dropped;
mod sought;

pub(crate) use dropped::Dropped;
pub use sought::Sought;
pub(crate) use sought::Tests;

/// Bytes charged per SIREAD entry on top of its key bytes.
const SIREAD_OVERHEAD: usize = 48;
/// Bytes charged per tracked transaction.
const NODE_COST: usize = 160;
/// Bytes charged per rw-antidependency edge.
const EDGE_COST: usize = 32;

#[derive(Debug)]
struct Node {
    snapshot: Timestamp,
    /// Set when the transaction commits (enters the log); a committing
    /// transaction counts as committed, as a prepared one does in Postgres.
    commit: Option<Timestamp>,
    declared_read_only: bool,
    wrote: bool,
    /// Transactions with an rw-antidependency to this one: they read what this one wrote.
    ins: BTreeSet<TxnId>,
    /// Transactions this one has an rw-antidependency to.
    outs: BTreeSet<TxnId>,
    points: Vec<Box<[u8]>>,
    doomed: bool,
    /// The earliest commit among out-neighbours already dropped from the
    /// graph: Postgres's summarised conflict-out, so a committed T3 still
    /// counts after its own state is gone.
    summary_out: Option<Timestamp>,
}

impl Node {
    fn read_only(&self) -> bool {
        self.declared_read_only || (self.commit.is_some() && !self.wrote)
    }
}

#[derive(Debug)]
struct Range {
    id: TxnId,
    start: Bound<Box<[u8]>>,
    end: Bound<Box<[u8]>>,
    /// Of the rows in it, what was read; all without.
    sought: Option<Sought>,
}

impl Range {
    fn cost(&self) -> usize {
        let sought = self.sought.as_ref().map_or(0, Sought::bytes);
        SIREAD_OVERHEAD + bound_len(&self.start) + bound_len(&self.end) + sought
    }
}

/// The SSI state of one leader.
#[derive(Debug)]
pub(crate) struct Ssi {
    nodes: BTreeMap<TxnId, Node>,
    points: BTreeMap<Box<[u8]>, BTreeSet<TxnId>>,
    ranges: Vec<Range>,
    by_commit: BTreeMap<Timestamp, TxnId>,
    /// Uncommitted transactions by snapshot, so the oldest is the first.
    open: BTreeSet<(Timestamp, TxnId)>,
    bytes: usize,
    budget: usize,
    dropped: Vec<Dropped>,
}

/// SIREAD state is over its budget.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct OverBudget;

impl Ssi {
    pub(crate) fn new(budget: usize) -> Self {
        Ssi {
            nodes: BTreeMap::new(),
            points: BTreeMap::new(),
            ranges: Vec::new(),
            by_commit: BTreeMap::new(),
            open: BTreeSet::new(),
            bytes: 0,
            budget,
            dropped: Vec::new(),
        }
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(crate) fn tracked(&self) -> usize {
        self.nodes.len()
    }

    /// Starts tracking a serializable transaction; refused past the budget.
    pub(crate) fn register(
        &mut self,
        id: TxnId,
        snapshot: Timestamp,
        declared_read_only: bool,
    ) -> Result<(), OverBudget> {
        if self.bytes + NODE_COST > self.budget {
            return Err(OverBudget);
        }
        self.bytes += NODE_COST;
        self.open.insert((snapshot, id));
        self.nodes.insert(
            id,
            Node {
                snapshot,
                commit: None,
                declared_read_only,
                wrote: false,
                ins: BTreeSet::new(),
                outs: BTreeSet::new(),
                points: Vec::new(),
                doomed: false,
                summary_out: None,
            },
        );
        Ok(())
    }

    /// Everyone tracked, open or committed.
    pub(crate) fn all_tracked(&self) -> impl Iterator<Item = TxnId> + '_ {
        self.nodes.keys().copied()
    }

    pub(crate) fn is_tracked(&self, id: TxnId) -> bool {
        self.nodes.contains_key(&id)
    }

    pub(crate) fn is_doomed(&self, id: TxnId) -> bool {
        self.nodes.get(&id).is_some_and(|n| n.doomed)
    }

    pub(crate) fn note_write(&mut self, id: TxnId) {
        if let Some(n) = self.nodes.get_mut(&id) {
            n.wrote = true;
        }
    }

    /// A SIREAD lock on one key.
    pub(crate) fn read_point(&mut self, id: TxnId, key: &[u8]) -> Result<(), OverBudget> {
        if self.points.get(key).is_some_and(|s| s.contains(&id)) {
            return Ok(());
        }
        let cost = SIREAD_OVERHEAD + key.len();
        if self.bytes + cost > self.budget {
            return Err(OverBudget);
        }
        self.bytes += cost;
        self.points.entry(Box::from(key)).or_default().insert(id);
        if let Some(n) = self.nodes.get_mut(&id) {
            n.points.push(Box::from(key));
        }
        Ok(())
    }

    /// A SIREAD lock on a scanned range: a later write anywhere in it conflicts, or if the range was
    /// searched, one of a row that the search finds.
    pub(crate) fn read_range(
        &mut self,
        id: TxnId,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        sought: Option<&Sought>,
    ) -> Result<(), OverBudget> {
        let range = Range {
            id,
            start: start.map(Box::from),
            end: end.map(Box::from),
            sought: sought.cloned(),
        };
        let cost = range.cost();
        if self.bytes + cost > self.budget {
            return Err(OverBudget);
        }
        self.bytes += cost;
        self.ranges.push(range);
        Ok(())
    }

    /// Transactions holding a SIREAD lock that covers `key`, where `finds` says whether a search finds
    /// what is written there. What it found before, its transaction read by key.
    pub(crate) fn readers_of(
        &self,
        key: &[u8],
        mut finds: impl FnMut(&Sought) -> bool,
    ) -> BTreeSet<TxnId> {
        let mut out: BTreeSet<TxnId> = self.points.get(key).cloned().unwrap_or_default();
        for r in &self.ranges {
            if !contains(&r.start, &r.end, key) || out.contains(&r.id) {
                continue;
            }
            if r.sought.as_ref().is_none_or(&mut finds) {
                out.insert(r.id);
            }
        }
        out
    }

    /// The tracked transaction that committed at `ts`.
    pub(crate) fn writer_at(&self, ts: Timestamp) -> Option<TxnId> {
        self.by_commit.get(&ts).copied()
    }

    fn concurrent(&self, a: TxnId, b: TxnId) -> bool {
        let (Some(x), Some(y)) = (self.nodes.get(&a), self.nodes.get(&b)) else {
            return false;
        };
        x.commit.is_none_or(|c| c > y.snapshot) && y.commit.is_none_or(|c| c > x.snapshot)
    }

    /// Records `reader -rw-> writer`: the reader did not see the writer's
    /// write. Returns the transactions a dangerous structure dooms. Refused
    /// past the budget; the caller then fails the acting transaction, since
    /// a conflict it cannot record it must not ignore.
    pub(crate) fn add_edge(
        &mut self,
        reader: TxnId,
        writer: TxnId,
    ) -> Result<Vec<TxnId>, OverBudget> {
        if reader == writer
            || !self.concurrent(reader, writer)
            || self.nodes[&reader].outs.contains(&writer)
        {
            return Ok(Vec::new());
        }
        if self.bytes + EDGE_COST > self.budget {
            return Err(OverBudget);
        }
        self.bytes += EDGE_COST;
        if let Some(n) = self.nodes.get_mut(&reader) {
            n.outs.insert(writer);
        }
        if let Some(w) = self.nodes.get_mut(&writer) {
            w.ins.insert(reader);
        }
        let mut victims = Vec::new();
        // The reader as pivot: T1 -> reader -> writer.
        let ins: Vec<TxnId> = self.nodes[&reader].ins.iter().copied().collect();
        for t1 in ins {
            self.check(t1, reader, writer, &mut victims);
        }
        // The writer as pivot: reader -> writer -> T3.
        let outs: Vec<TxnId> = self.nodes[&writer].outs.iter().copied().collect();
        for t3 in outs {
            self.check(reader, writer, t3, &mut victims);
        }
        if let Some(c3) = self.nodes[&writer].summary_out {
            self.check_against(reader, writer, c3, false, &mut victims);
        }
        self.doom(&victims);
        Ok(victims)
    }

    /// `id` commits at `ts`; it may be the first committer (T3) of a
    /// dangerous structure. Returns the transactions doomed.
    pub(crate) fn commit(&mut self, id: TxnId, ts: Timestamp) -> Vec<TxnId> {
        self.end_drops(id, Some(ts));
        let Some(n) = self.nodes.get_mut(&id) else {
            return Vec::new();
        };
        n.commit = Some(ts);
        let snapshot = n.snapshot;
        self.open.remove(&(snapshot, id));
        self.by_commit.insert(ts, id);
        let mut victims = Vec::new();
        let pivots: Vec<TxnId> = self.nodes[&id].ins.iter().copied().collect();
        for t2 in pivots {
            let t1s: Vec<TxnId> = self
                .nodes
                .get(&t2)
                .map(|n| n.ins.iter().copied().collect())
                .unwrap_or_default();
            for t1 in t1s {
                self.check(t1, t2, id, &mut victims);
            }
        }
        self.doom(&victims);
        victims
    }

    /// Whether T1 -> T2 -> T3 is dangerous, and if so its victim.
    fn check(&self, t1: TxnId, t2: TxnId, t3: TxnId, victims: &mut Vec<TxnId>) {
        let Some(c3) = self.nodes.get(&t3).and_then(|n| n.commit) else {
            return;
        };
        self.check_against(t1, t2, c3, t1 == t3, victims);
    }

    /// The dangerous-structure test against a T3 known by its commit timestamp.
    fn check_against(
        &self,
        t1: TxnId,
        t2: TxnId,
        c3: Timestamp,
        t1_is_t3: bool,
        victims: &mut Vec<TxnId>,
    ) {
        let (Some(n1), Some(n2)) = (self.nodes.get(&t1), self.nodes.get(&t2)) else {
            return;
        };
        if n2.commit.is_some_and(|c| c < c3) {
            return;
        }
        if !t1_is_t3 {
            if n1.commit.is_some_and(|c| c < c3) {
                return;
            }
            if n1.read_only() && c3 >= n1.snapshot {
                return;
            }
        }
        let victim = if n2.commit.is_none() {
            t2
        } else if !t1_is_t3 && n1.commit.is_none() {
            t1
        } else {
            return;
        };
        if !victims.contains(&victim) {
            victims.push(victim);
        }
    }

    fn doom(&mut self, victims: &[TxnId]) {
        for v in victims {
            if let Some(n) = self.nodes.get_mut(v) {
                n.doomed = true;
            }
        }
    }

    /// An aborted transaction: its locks and edges go (Postgres drops an
    /// aborted transaction's conflicts).
    pub(crate) fn abort(&mut self, id: TxnId) {
        self.end_drops(id, None);
        self.remove(id);
    }

    /// Drops committed transactions no open serializable transaction
    /// overlaps: nothing can add an edge to them any more.
    pub(crate) fn cleanup(&mut self) {
        let oldest_open = self.open.first().map(|(s, _)| *s);
        while let Some((&c, &id)) = self.by_commit.first_key_value() {
            if oldest_open.is_some_and(|s| c > s) {
                break;
            }
            self.remove(id);
        }
        self.forget_drops(oldest_open);
    }

    fn remove(&mut self, id: TxnId) {
        let Some(n) = self.nodes.remove(&id) else {
            return;
        };
        self.open.remove(&(n.snapshot, id));
        self.bytes -= NODE_COST + EDGE_COST * (n.ins.len() + n.outs.len());
        for key in &n.points {
            self.bytes -= SIREAD_OVERHEAD + key.len();
            if let Some(set) = self.points.get_mut(key) {
                set.remove(&id);
                if set.is_empty() {
                    self.points.remove(key);
                }
            }
        }
        let mut freed = 0;
        self.ranges.retain(|r| {
            if r.id == id {
                freed += r.cost();
            }
            r.id != id
        });
        self.bytes -= freed;
        for other in n.ins.iter().chain(n.outs.iter()) {
            if let Some(o) = self.nodes.get_mut(other) {
                o.ins.remove(&id);
                o.outs.remove(&id);
                // A committed transaction leaves its commit behind as a summarised
                // T3 for whoever has an rw-antidependency to it.
                if let Some(c) = n.commit
                    && n.ins.contains(other)
                {
                    o.summary_out = Some(o.summary_out.map_or(c, |s| s.min(c)));
                }
            }
        }
        if let Some(c) = n.commit {
            self.by_commit.remove(&c);
        }
    }
}

fn bound_len(b: &Bound<Box<[u8]>>) -> usize {
    match b {
        Bound::Included(k) | Bound::Excluded(k) => k.len(),
        Bound::Unbounded => 0,
    }
}

fn contains(start: &Bound<Box<[u8]>>, end: &Bound<Box<[u8]>>, key: &[u8]) -> bool {
    let above = match start {
        Bound::Included(s) => key >= &**s,
        Bound::Excluded(s) => key > &**s,
        Bound::Unbounded => true,
    };
    let below = match end {
        Bound::Included(e) => key <= &**e,
        Bound::Excluded(e) => key < &**e,
        Bound::Unbounded => true,
    };
    above && below
}

#[cfg(test)]
mod tests;
