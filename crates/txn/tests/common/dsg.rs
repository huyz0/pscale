//! A direct serialization graph checker (Adya): from what committed
//! transactions read and wrote, and each key's version order, find the
//! anomalies each isolation level forbids. Independent of the engine: it
//! sees only values, never the engine's bookkeeping.

use std::collections::{BTreeMap, BTreeSet};

/// One committed transaction as clients observed it.
#[derive(Clone, Debug, Default)]
pub struct Observed {
    /// (key, value read; `None` if absent)
    pub reads: Vec<(u8, Option<u64>)>,
    /// (key, value written); values are unique across the history
    pub writes: Vec<(u8, u64)>,
    /// The transaction's own values share `value >> 8` with this tag: a
    /// read of one of them is a read of its own write, not a dependency.
    pub own: Option<u64>,
    /// Keys it inserted where a transaction it does not see had deleted the row: another row,
    /// which does not depend on that delete, as in Postgres.
    pub born: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Ww,
    Wr,
    Rw,
}

/// What a level forbids, found in a history.
#[derive(Debug, PartialEq, Eq)]
pub enum Anomaly {
    /// G1a: a committed transaction read a value no committed transaction wrote.
    AbortedRead { reader: usize, key: u8, value: u64 },
    /// G0 or G1c: a cycle of write and read dependencies.
    DependencyCycle(Vec<usize>),
    /// G-single: a cycle with exactly one anti-dependency.
    GSingle { from: usize, to: usize },
    /// G2: any other cycle.
    Cycle(Vec<usize>),
}

pub struct Graph {
    edges: BTreeMap<usize, BTreeSet<(usize, Kind)>>,
    n: usize,
    pub aborted_reads: Vec<Anomaly>,
}

impl Graph {
    /// `order[key]` lists the values of `key` in commit order.
    pub fn build(txns: &[Observed], order: &BTreeMap<u8, Vec<u64>>) -> Self {
        let mut writer: BTreeMap<u64, usize> = BTreeMap::new();
        for (i, t) in txns.iter().enumerate() {
            for (_, v) in &t.writes {
                writer.insert(*v, i);
            }
        }
        let mut g = Graph {
            edges: BTreeMap::new(),
            n: txns.len(),
            aborted_reads: Vec::new(),
        };
        for (key, vs) in order {
            for pair in vs.windows(2) {
                if let (Some(&a), Some(&b)) = (writer.get(&pair[0]), writer.get(&pair[1]))
                    && !txns[b].born.contains(key)
                {
                    g.add(a, b, Kind::Ww);
                }
            }
        }
        for (r, t) in txns.iter().enumerate() {
            for &(key, value) in &t.reads {
                if value.is_some_and(|v| t.own.is_some_and(|o| v >> 8 == o >> 8)) {
                    continue;
                }
                let versions = order.get(&key).map(Vec::as_slice).unwrap_or(&[]);
                let next = match value {
                    None => 0,
                    Some(v) => {
                        let Some(&w) = writer.get(&v) else {
                            g.aborted_reads.push(Anomaly::AbortedRead {
                                reader: r,
                                key,
                                value: v,
                            });
                            continue;
                        };
                        g.add(w, r, Kind::Wr);
                        let i = versions.iter().position(|x| *x == v);
                        i.map_or(versions.len(), |i| i + 1)
                    }
                };
                // The writer of the next version, and whoever then inserted a row of its own.
                for (n, v) in versions.iter().skip(next).enumerate() {
                    let w2 = writer.get(v);
                    if n > 0 && !w2.is_some_and(|&w| txns[w].born.contains(&key)) {
                        break;
                    }
                    if let Some(&w2) = w2 {
                        g.add(r, w2, Kind::Rw);
                    }
                }
            }
        }
        g
    }

    fn add(&mut self, a: usize, b: usize, k: Kind) {
        if a != b {
            self.edges.entry(a).or_default().insert((b, k));
        }
    }

    fn reach(&self, from: usize, to: usize, kinds: &[Kind]) -> bool {
        let mut seen = vec![false; self.n];
        let mut stack = vec![from];
        while let Some(x) = stack.pop() {
            if x == to {
                return true;
            }
            if std::mem::replace(&mut seen[x], true) {
                continue;
            }
            for &(y, k) in self.edges.get(&x).into_iter().flatten() {
                if kinds.contains(&k) {
                    stack.push(y);
                }
            }
        }
        false
    }

    fn cycle(&self, kinds: &[Kind]) -> Option<Vec<usize>> {
        for (&a, outs) in &self.edges {
            for &(b, k) in outs {
                if kinds.contains(&k) && self.reach(b, a, kinds) {
                    return Some(vec![a, b]);
                }
            }
        }
        None
    }

    /// G1: aborted reads and dependency cycles (forbidden at READ COMMITTED and above).
    pub fn g1(&self) -> Option<Anomaly> {
        if let Some(a) = self.aborted_reads.first() {
            return Some(match a {
                Anomaly::AbortedRead { reader, key, value } => Anomaly::AbortedRead {
                    reader: *reader,
                    key: *key,
                    value: *value,
                },
                _ => unreachable!(),
            });
        }
        self.cycle(&[Kind::Ww, Kind::Wr])
            .map(Anomaly::DependencyCycle)
    }

    /// G-single (forbidden at REPEATABLE READ and above).
    pub fn g_single(&self) -> Option<Anomaly> {
        for (&a, outs) in &self.edges {
            for &(b, k) in outs {
                if k == Kind::Rw && self.reach(b, a, &[Kind::Ww, Kind::Wr]) {
                    return Some(Anomaly::GSingle { from: a, to: b });
                }
            }
        }
        None
    }

    /// Any cycle (forbidden at SERIALIZABLE).
    pub fn any_cycle(&self) -> Option<Anomaly> {
        self.cycle(&[Kind::Ww, Kind::Wr, Kind::Rw])
            .map(Anomaly::Cycle)
    }
}
