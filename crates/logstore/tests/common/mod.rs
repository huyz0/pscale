//! A model of what the log store must give back, and random operations to drive both.

#![allow(dead_code)]

use std::collections::BTreeMap;

use bytes::Bytes;
use pscale_logstore::{GroupLog, LogStore};
use pscale_raft::{Entry, EntryKind, HardState, Index, Membership};
use pscale_sim::{Entropy, LogDisk, SimDisk};

/// The groups' logs as the store must return them, applied operation by operation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Model {
    pub groups: BTreeMap<u64, GroupLog>,
}

/// One operation on one group.
#[derive(Clone, Debug)]
pub enum Op {
    /// Entries from `from` (overwriting the later ones), `n` of them, in `term`.
    Append {
        group: u64,
        from: Index,
        n: u64,
        term: u64,
    },
    HardState {
        group: u64,
        term: u64,
    },
    Commit {
        group: u64,
        index: Index,
    },
    Purge {
        group: u64,
        index: Index,
    },
    /// The group leaves the node.
    Forget {
        group: u64,
    },
    Flush,
}

impl Model {
    pub fn last(&self, g: u64) -> Index {
        self.groups
            .get(&g)
            .map_or(0, |l| l.base + l.entries.len() as Index)
    }

    pub fn base(&self, g: u64) -> Index {
        self.groups.get(&g).map_or(0, |l| l.base)
    }

    pub fn term_at(&self, g: u64, i: Index) -> u64 {
        let l = &self.groups[&g];
        if i == l.base {
            l.base_term
        } else {
            l.entries[(i - l.base - 1) as usize].term
        }
    }

    /// A random operation that keeps each group's log a valid Raft log.
    pub fn random_op(&self, rng: &mut Entropy, groups: u64) -> Op {
        let group = rng.below(groups);
        let last = self.last(group);
        let base = self.base(group);
        match rng.below(10) {
            0..=4 => {
                let from = if last > base && rng.chance(0.2) {
                    base + 1 + rng.below(last - base)
                } else {
                    last + 1
                };
                Op::Append {
                    group,
                    from,
                    n: 1 + rng.below(4),
                    term: 1 + rng.below(5),
                }
            }
            5 => Op::HardState {
                group,
                term: rng.below(100),
            },
            6 => Op::Commit {
                group,
                index: rng.below(last + 1),
            },
            7 if last > base => Op::Purge {
                group,
                index: base + 1 + rng.below(last - base),
            },
            8 if rng.chance(0.05) => Op::Forget { group },
            _ => Op::Flush,
        }
    }

    /// Applies `op` to the model and hands it to the store.
    pub fn apply<D: LogDisk>(&mut self, op: &Op, store: &mut LogStore<D>) -> std::io::Result<()> {
        match *op {
            Op::Append {
                group,
                from,
                n,
                term,
            } => {
                let log = self.groups.entry(group).or_default();
                let keep = (from - log.base - 1) as usize;
                let truncate = (keep < log.entries.len()).then_some(from - 1);
                log.entries.truncate(keep);
                let mut new = Vec::new();
                for i in 0..n {
                    let index = from + i;
                    let kind = if index % 7 == 0 {
                        EntryKind::Config(Membership::new([1, 2, index]))
                    } else if index % 5 == 0 {
                        EntryKind::Noop
                    } else {
                        EntryKind::Normal
                    };
                    let data = Bytes::from(
                        format!("g{group} t{term} i{index}").repeat(1 + (index as usize % 3)),
                    );
                    new.push(Entry {
                        term,
                        index,
                        kind,
                        data,
                    });
                }
                log.entries.extend(new.iter().cloned());
                store.append(group, truncate, &new, None, None);
            }
            Op::HardState { group, term } => {
                let log = self.groups.entry(group).or_default();
                let hs = HardState {
                    term,
                    vote: (term % 3 != 0).then_some(term % 4),
                    commit: log.hard_state.commit,
                    epoch: term / 10,
                    promised: term / 9,
                    promised_to: (term % 2 == 0).then_some((term, term % 4 == 0)),
                    membership: Membership::new(1..=(term % 6 + 1)),
                    conf_index: term / 2,
                };
                log.hard_state = hs.clone();
                store.append(group, None, &[], Some(&hs), None);
            }
            Op::Commit { group, index } => {
                self.groups.entry(group).or_default().hard_state.commit = index;
                store.append(group, None, &[], None, Some(index));
            }
            Op::Purge { group, index } => {
                let term = self.term_at(group, index);
                let log = self.groups.get_mut(&group).expect("purge of a known group");
                let n = (index - log.base) as usize;
                log.entries.drain(..n);
                log.base = index;
                log.base_term = term;
                store.purge(group, index, term);
            }
            Op::Forget { group } => {
                self.groups.remove(&group);
                store.forget(group);
            }
            Op::Flush => store.flush()?,
        }
        Ok(())
    }
}

/// Compares what a reopen returned with the model, ignoring groups the model only knows empty.
pub fn same(found: &BTreeMap<u64, GroupLog>, model: &Model) -> bool {
    let nonempty = |m: &BTreeMap<u64, GroupLog>| -> BTreeMap<u64, GroupLog> {
        m.iter()
            .filter(|(_, l)| **l != GroupLog::default())
            .map(|(g, l)| (*g, l.clone()))
            .collect()
    };
    nonempty(found) == nonempty(&model.groups)
}

/// The first group whose reopened log differs from the model, both sides, for a message.
pub fn first_diff(found: &BTreeMap<u64, GroupLog>, model: &Model) -> String {
    let empty = GroupLog::default();
    for g in found.keys().chain(model.groups.keys()) {
        let a = found.get(g).unwrap_or(&empty);
        let b = model.groups.get(g).unwrap_or(&empty);
        if a != b {
            let idx = |l: &GroupLog| {
                l.entries
                    .iter()
                    .map(|e| (e.index, e.term))
                    .collect::<Vec<_>>()
            };
            return format!(
                "group {g}: found base {} {} commit {} hs {:?} entries {:?}\n model base {} {} commit {} hs {:?} entries {:?}",
                a.base,
                a.base_term,
                a.hard_state.commit,
                a.hard_state.term,
                idx(a),
                b.base,
                b.base_term,
                b.hard_state.commit,
                b.hard_state.term,
                idx(b)
            );
        }
    }
    String::new()
}

/// A crash that may also leave blocks of zeros after the last write, as the real disk writes them
/// ahead (`DirDisk`) and keeps them when the writes over them are lost.
pub fn crash(disk: &mut SimDisk, rng: &mut Entropy) {
    disk.crash(rng);
    if let Some(&last) = disk.list().unwrap().last()
        && rng.chance(0.5)
    {
        let len = disk.contents(last).unwrap().len() as u64;
        let zeros = vec![0; 4096 * (1 + rng.below(20)) as usize];
        disk.write_at(last, len.next_multiple_of(4096), &zeros)
            .unwrap();
        disk.sync(last).unwrap();
    }
}
