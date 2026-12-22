//! Random transactions of concurrent sessions, and what each isolation level promises of them
//! (Kingsbury and Alvaro's Elle: an append tells the order of a row's versions). Every
//! transaction appends its number to rows' texts and reads them, so a row's last text is the
//! list of who wrote it, and each read is a beginning of that list. From them follow who read
//! from, wrote over and was overwritten by whom.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use std::collections::{BTreeMap, BTreeSet};

use client::Client;

/// What one transaction did, in the order it did it.
struct Txn {
    id: u32,
    committed: bool,
    reads: Vec<(u32, Vec<u32>)>,
    appends: Vec<u32>,
}

/// SplitMix64: a small generator, the same on every run.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % n
    }
}

const KEYS: u64 = 5;

fn list(text: &str) -> Vec<u32> {
    text.split(',')
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().unwrap())
        .collect()
}

/// The rows of an answer; `None` if it is an error, which must be one that a retry cures.
fn rows(answer: &[String]) -> Option<Vec<String>> {
    if let Some(e) = answer.iter().find(|l| l.starts_with("error")) {
        let retry = ["40001", "40P01", "23505"];
        assert!(retry.iter().any(|c| e.contains(c)), "{e}");
        return None;
    }
    let row = answer.iter().filter_map(|l| l.strip_prefix("row "));
    Some(row.map(String::from).collect())
}

/// One transaction of a few reads and appends.
fn transaction(c: &mut Client, id: u32, level: &str, rng: &mut Rng) -> Txn {
    let mut t = Txn {
        id,
        committed: false,
        reads: Vec::new(),
        appends: Vec::new(),
    };
    assert!(rows(&c.query(&format!("begin isolation level {level}"))).is_some());
    for _ in 0..1 + rng.below(4) {
        let k = rng.below(KEYS) as u32;
        let done = match rng.below(5) {
            0 | 1 => {
                let r = rows(&c.query(&format!("select v from t where k = {k}")));
                r.map(|r| t.reads.push((k, r.first().map_or(vec![], |v| list(v)))))
            }
            // Through the index, several rows at once.
            2 => {
                let sql = format!("select k, v from t where g = {} order by k", k % 2);
                rows(&c.query(&sql)).map(|r| {
                    for row in r {
                        let (k, v) = row.split_once(" | ").unwrap();
                        t.reads.push((k.parse().unwrap(), list(v)));
                    }
                })
            }
            _ => {
                let sql = format!("update t set v = v || ',{id}' where k = {k} returning k");
                match rows(&c.query(&sql)) {
                    Some(r) if r.is_empty() => {
                        let sql = format!("insert into t values ({k}, {}, '{id}')", k % 2);
                        rows(&c.query(&sql)).map(|_| t.appends.push(k))
                    }
                    r => r.map(|_| t.appends.push(k)),
                }
            }
        };
        if done.is_none() {
            c.query("rollback");
            return t;
        }
        // Lets others in between, whatever the machine.
        std::thread::yield_now();
    }
    let end = if rng.below(10) == 0 {
        "rollback"
    } else {
        "commit"
    };
    t.committed = rows(&c.query(end)).is_some() && end == "commit";
    t
}

/// Runs the workload; returns the transactions and each row's last list.
fn run(level: &'static str, seed: u64) -> (Vec<Txn>, BTreeMap<u32, Vec<u32>>) {
    let server = server::start(pscale_gateway::Settings::default());
    let login = || Client::login(&server.addr, &[("database", "o")]).unwrap();
    let mut admin = login();
    admin.query("create table t (k int primary key, g int, v text)");
    let (sessions, each) = (6, 60);
    let running: Vec<_> = (0..sessions)
        .map(|s| {
            let mut c = login();
            std::thread::spawn(move || {
                c.query("set deadlock_timeout = '5ms'");
                let mut rng = Rng(seed * 1000 + s);
                let one = |i| transaction(&mut c, (s * each + i + 1) as u32, level, &mut rng);
                (0..each).map(one).collect::<Vec<Txn>>()
            })
        })
        .collect();
    // The index comes while they write.
    let made = admin.query("create index t_g on t (g)");
    assert_eq!(made, ["done CREATE INDEX", "ready I"]);
    let all = running.into_iter().flat_map(|r| r.join().unwrap());
    let all: Vec<Txn> = all.collect();
    let last = rows(&admin.query("select k, v from t")).unwrap();
    let last = last.iter().map(|r| r.split_once(" | ").unwrap());
    let last = last.map(|(k, v)| (k.parse().unwrap(), list(v))).collect();
    // Heap and index agree.
    let by_index = rows(&admin.query("select count(*) from t where g = 0")).unwrap();
    let by_scan = rows(&admin.query("select count(*) from t where g + 0 = 0")).unwrap();
    assert_eq!(by_index, by_scan);
    (all, last)
}

type Edges = BTreeMap<u32, BTreeSet<u32>>;

fn reaches(edges: &[&Edges], from: u32, to: u32) -> bool {
    let (mut seen, mut todo) = (BTreeSet::new(), vec![from]);
    while let Some(t) = todo.pop() {
        if t == to {
            return true;
        }
        if seen.insert(t) {
            todo.extend(edges.iter().filter_map(|e| e.get(&t)).flatten());
        }
    }
    false
}

/// What the level forbids and the history shows.
fn anomalies(level: &str, all: &[Txn], last: &BTreeMap<u32, Vec<u32>>) -> BTreeSet<&'static str> {
    let mut out = BTreeSet::new();
    let committed: BTreeSet<u32> = all.iter().filter(|t| t.committed).map(|t| t.id).collect();
    // `before`: read from or written over; `after`: overwrote what the first had read.
    let (mut before, mut after) = (Edges::new(), Edges::new());
    for (k, versions) in last {
        if versions.iter().any(|w| !committed.contains(w)) {
            out.insert("an aborted write is there");
        }
        for t in all.iter().filter(|t| t.committed) {
            let wrote = t.appends.iter().filter(|a| *a == k).count();
            if versions.iter().filter(|w| **w == t.id).count() != wrote {
                out.insert("a write is lost");
            }
        }
        for w in versions.windows(2).filter(|w| w[0] != w[1]) {
            before.entry(w[0]).or_default().insert(w[1]);
        }
    }
    let empty = Vec::new();
    for t in all.iter().filter(|t| t.committed) {
        for (k, read) in &t.reads {
            let versions = last.get(k).unwrap_or(&empty);
            if !versions.starts_with(read) {
                out.insert("a read of what was never committed");
                continue;
            }
            let from = read.iter().rev().find(|w| **w != t.id);
            let next = versions[read.len()..].iter().find(|w| **w != t.id);
            if let Some(w) = from {
                before.entry(*w).or_default().insert(t.id);
                // All of a transaction's writes to a row, or none.
                if read.last() == Some(w) && versions.get(read.len()) == Some(w) {
                    out.insert("a part of a transaction was read");
                }
            }
            if let Some(w) = next
                && read.last() != Some(&t.id)
            {
                after.entry(t.id).or_default().insert(*w);
            }
        }
    }
    let cycle = |first: &Edges, rest: &[&Edges]| {
        first
            .iter()
            .any(|(a, to)| to.iter().any(|b| reaches(rest, *b, *a)))
    };
    if cycle(&before, &[&before]) {
        out.insert("a cycle of reads and writes");
    }
    if level != "read committed" && cycle(&after, &[&before]) {
        out.insert("a snapshot that is not one");
    }
    if level == "serializable" && cycle(&after, &[&before, &after]) {
        out.insert("no serial order");
    }
    out
}

fn holds(level: &'static str) {
    let mut committed = 0;
    for seed in 1..=3 {
        let (all, last) = run(level, seed);
        committed += all.iter().filter(|t| t.committed).count();
        assert_eq!(
            anomalies(level, &all, &last),
            BTreeSet::new(),
            "seed {seed}"
        );
    }
    assert!(
        committed > 200,
        "only {committed} committed: nothing was tried"
    );
}

#[test]
fn read_committed_loses_nothing_and_reads_only_what_was_committed() {
    holds("read committed");
}

#[test]
fn repeatable_read_reads_one_snapshot() {
    holds("repeatable read");
}

#[test]
fn serializable_has_a_serial_order() {
    holds("serializable");
}

/// The checks see what a weaker level lets through.
#[test]
fn a_weaker_level_is_found_out() {
    let found = |level, asked| {
        (1..20).any(|seed| {
            let (all, last) = run(level, seed);
            !anomalies(asked, &all, &last).is_empty()
        })
    };
    assert!(found("read committed", "repeatable read"));
    assert!(found("repeatable read", "serializable"));
}
