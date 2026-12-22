//! Groups with voters on several nodes: what was acknowledged is there after any crash of a minority,
//! and nobody reads the past.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;

use std::collections::BTreeMap;
use std::io::Write;
use std::time::Duration;

use cluster::World;
use common::{Commit, begin_with, poll};
use pscale_raft::NodeId;
use pscale_store::{Chunk, Ended, Limits, Store, StoreError};
use pscale_txlog::GroupId;
use pscale_txn::Isolation::ReadCommitted;

/// Rows of one transaction.
const ROWS: u64 = 3;

/// Each group has a database of its own.
fn key(group: GroupId, name: &str) -> Vec<u8> {
    [&(100 + group).to_be_bytes(), name.as_bytes()].concat()
}

/// A commit on its way.
struct Asked {
    node: NodeId,
    group: GroupId,
    /// The writer, and which of its transactions this is.
    who: u64,
    n: u64,
    commit: Commit,
}

/// What one writer was told.
#[derive(Default, Clone)]
struct Told {
    next: u64,
    /// The newest acknowledged.
    acked: u64,
    /// Those that failed for certain.
    refused: Vec<u64>,
}

/// Writers that each write `w<who>-<row> = n`, `n` ever larger, and `log-<who>-<n>`.
#[derive(Default)]
struct Writers {
    told: BTreeMap<(GroupId, u64), Told>,
    open: Vec<Asked>,
    acks: u64,
    unknown: u64,
}

impl Writers {
    /// The writer `who` begins its next commit at `node`, if that serves the group.
    fn begin(&mut self, w: &World, node: NodeId, group: GroupId, who: u64) {
        if self.open.iter().any(|a| (a.group, a.who) == (group, who)) {
            return;
        }
        let Ok(t) = begin_with(&w.store(node, group), ReadCommitted, Limits::default()) else {
            return;
        };
        let told = self.told.entry((group, who)).or_default();
        told.next += 1;
        let n = told.next;
        let log = t.write(&key(group, &format!("log-{who}-{n}")), Some(b""));
        let rows = (0..ROWS).map(|r| {
            let k = key(group, &format!("w{who}-{r}"));
            t.write(&k, Some(&n.to_be_bytes()))
        });
        let written = std::iter::once(log).chain(rows).collect::<Result<(), _>>();
        // One before it with an unknown outcome may hold the rows no longer: it ended.
        written.expect("nobody else writes them");
        let commit: Commit = Box::pin(async move { t.commit().await });
        let asked = Asked {
            node,
            group,
            who,
            n,
            commit,
        };
        self.open.push(asked);
    }

    /// Lets every commit go on as far as it can.
    fn poll(&mut self) {
        let mut i = 0;
        while i < self.open.len() {
            let Some(r) = poll(&mut self.open[i].commit) else {
                i += 1;
                continue;
            };
            let a = self.open.swap_remove(i);
            let told = self.told.get_mut(&(a.group, a.who)).unwrap();
            match r {
                Ok(e) => {
                    assert_eq!(e, Ended::Committed);
                    told.acked = a.n;
                    self.acks += 1;
                }
                Err(StoreError::Unknown) => self.unknown += 1,
                Err(_) => told.refused.push(a.n),
            }
        }
    }

    /// The sessions of `node` end with it.
    fn lose(&mut self, node: NodeId) {
        self.open.retain(|a| a.node != node);
    }

    /// A read at a node that says it serves has every commit acknowledged before.
    fn check_reads(&self, w: &World, node: NodeId, group: GroupId, seed: u64) {
        let s = w.store(node, group);
        let Ok(t) = begin_with(&s, ReadCommitted, Limits::default()) else {
            return;
        };
        for ((g, who), told) in &self.told {
            if *g != group {
                continue;
            }
            let view = t.view().unwrap();
            let seen: Vec<u64> = (0..ROWS)
                .map(|r| {
                    let k = key(group, &format!("w{who}-{r}"));
                    let mut read = Box::pin(async {
                        t.read(view, &k, |v| {
                            v.map_or(0, |v| u64::from_be_bytes(v.try_into().unwrap()))
                        })
                        .await
                        .unwrap()
                    });
                    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
                    match read.as_mut().poll(&mut cx) {
                        std::task::Poll::Ready(n) => n,
                        // It waits for a commit on its way.
                        std::task::Poll::Pending => u64::MAX,
                    }
                })
                .collect();
            for n in &seen {
                assert!(
                    *n >= told.acked,
                    "seed {seed}, {} ms: node {node} of group {group} read {n}, {} was acknowledged",
                    w.time.ms(),
                    told.acked
                );
            }
        }
    }
}

/// Every row of `group`'s database.
fn dump(s: &Store, group: GroupId) -> BTreeMap<String, Vec<u8>> {
    common::run(async {
        let t = begin_with(s, ReadCommitted, Limits::default()).unwrap();
        let view = t.view().unwrap();
        let (mut c, mut rows) = (Chunk::new(), BTreeMap::new());
        let (from, to) = (key(group, ""), key(group + 1, ""));
        loop {
            use std::ops::Bound::{Excluded, Included};
            let r = t.scan(view, Included(&from), Excluded(&to), &mut c).await;
            r.unwrap();
            for i in 0..c.len() {
                let (k, v) = c.row(i);
                rows.insert(String::from_utf8(k[8..].to_vec()).unwrap(), v.to_vec());
            }
            if !c.more() {
                return rows;
            }
        }
    })
}

/// What `group` holds is what the writers were told.
fn check_all(w: &World, node: NodeId, group: GroupId, told: &Writers, seed: u64) {
    let rows = dump(&w.store(node, group), group);
    for ((g, who), told) in &told.told {
        if *g != group {
            continue;
        }
        let logged: Vec<u64> = (1..=told.next)
            .filter(|n| rows.contains_key(&format!("log-{who}-{n}")))
            .collect();
        let last = logged.last().copied().unwrap_or(0);
        let at = format!("seed {seed}, group {group}, writer {who}");
        assert!(last >= told.acked, "{at}: lost {} after {last}", told.acked);
        for n in &told.refused {
            assert!(!logged.contains(n), "{at}: {n} was refused and is there");
        }
        for r in 0..ROWS {
            let v = rows.get(&format!("w{who}-{r}"));
            let n = v.map_or(0, |v| u64::from_be_bytes(v[..].try_into().unwrap()));
            assert_eq!(n, last, "{at}: a commit is there in part");
        }
    }
}

const GROUPS: u64 = 2;

/// Half a minute of writes while machines crash, hang and lose each other, one at a time. Adds how long
/// nobody served a group each time, in milliseconds.
fn faults(seed: u64, missed: &mut Vec<u64>, acks: &mut u64) {
    let mut w = World::new(seed, 3, GROUPS);
    w.start_all();
    let mut writers = Writers::default();
    // Since when nobody serves a group.
    let mut gone: BTreeMap<GroupId, u64> = BTreeMap::new();
    let mut fault: Option<(NodeId, u64)> = None;
    w.net.lock().unwrap().loss = w.rng.unit() * 0.05;
    w.net.lock().unwrap().delay = 1 + w.rng.below(20);
    let end = 30_000;
    while w.time.ms() < end {
        w.step();
        let now = w.time.ms();
        writers.poll();
        for group in 1..=GROUPS {
            for id in 1..=3 {
                if !w.is_up(id) {
                    continue;
                }
                // The first thing after it was held up is a read, before any tick.
                let woke = w.nodes[&id].held_until == now;
                if woke || now % 16 == id {
                    writers.check_reads(&w, id, group, seed);
                }
                if now % 4 == id {
                    let who = w.rng.below(3);
                    writers.begin(&w, id, group, who);
                }
            }
            if w.serving(group).is_empty() {
                gone.entry(group).or_insert(now);
            } else if let Some(since) = gone.remove(&group)
                && since > 3_000
            {
                missed.push(now - since);
            }
        }
        match fault {
            Some((id, until)) if now >= until => {
                fault = None;
                w.net.lock().unwrap().alone.clear();
                if w.nodes[&id].store.is_none() {
                    w.start(id);
                }
            }
            None if w.rng.chance(0.0005) && now > 3_000 => {
                let mut id = 1 + w.rng.below(3);
                // A leader, more often than not.
                if let (true, [leader, ..]) = (w.rng.chance(0.7), &w.serving(1)[..]) {
                    id = *leader;
                }
                let until = now + 500 + w.rng.below(4_000);
                match w.rng.below(4) {
                    0 | 1 => {
                        if w.rng.chance(0.5) {
                            // In the middle of what it writes.
                            let mut d = w.nodes[&id].disk.0.lock().unwrap();
                            d.dies_after = Some(d.ops + w.rng.below(3));
                            drop(d);
                            (0..20).for_each(|_| w.step());
                            writers.poll();
                        }
                        writers.lose(id);
                        w.crash(id);
                    }
                    2 => {
                        w.net.lock().unwrap().alone.insert(id);
                    }
                    _ => w.nodes.get_mut(&id).unwrap().held_until = until,
                }
                fault = Some((id, until));
            }
            _ => {}
        }
    }
    missed.extend(gone.values().map(|since| end - since));
    // One of them is lost for good; the others have it all.
    w.net.lock().unwrap().alone.clear();
    for id in 1..=3 {
        w.nodes.get_mut(&id).unwrap().held_until = 0;
        if w.nodes[&id].store.is_none() {
            w.start(id);
        }
    }
    w.run(Duration::from_secs(1));
    writers.poll();
    let lost = 1 + w.rng.below(3);
    writers.lose(lost);
    w.crash(lost);
    for group in 1..=GROUPS {
        let id = w.elect(group);
        check_all(&w, id, group, &writers, seed);
    }
    *acks += writers.acks;
    writers.open.clear();
}

fn seeds(range: std::ops::Range<u64>) {
    let (mut missed, mut acks) = (Vec::new(), 0);
    let n = range.end - range.start;
    range.for_each(|seed| faults(seed, &mut missed, &mut acks));
    missed.sort_unstable();
    let p99 = missed[missed.len() * 99 / 100];
    let _ = writeln!(
        std::io::stdout(),
        "{acks} commits, {} leaders missed, p99 {p99} ms",
        missed.len()
    );
    assert!(acks > n * 1_000, "{acks} commits");
    assert!(missed.len() as u64 > n * 3, "{} faults", missed.len());
    // NFR-A4.
    assert!(p99 <= 5_000, "a leader was missed for {p99} ms");
}

#[test]
fn acknowledged_commits_outlive_any_one_machine() {
    seeds(0..4);
}

/// `SEEDS=0..200 cargo test --release -p pscale-store --test members long -- --ignored`.
#[test]
#[ignore = "a minute"]
fn long() {
    let range = std::env::var("SEEDS").unwrap_or("0..200".into());
    let (from, to) = range.split_once("..").unwrap();
    seeds(from.parse().unwrap()..to.parse().unwrap());
}
