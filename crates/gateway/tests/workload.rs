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
        let done = match rng.below(6) {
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
            3 => {
                let sql = format!(
                    "merge into t using (select {k} as k) s on t.k = s.k \
                     when matched and v = '' then delete \
                     when matched then update set v = v || ',{id}' \
                     when not matched then insert values (s.k, s.k % 2, '{id}')"
                );
                rows(&c.query(&sql)).map(|_| t.appends.push(k))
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

/// One statement of [`upserts_lose_nothing`]: what it adds to the sum of all counts.
fn upsert(c: &mut Client, table: &str, rng: &mut Rng) -> i64 {
    let (a, b) = (rng.below(3), rng.below(3));
    let update = "do update set n = t.n + excluded.n";
    let sql = match rng.below(8) {
        0 => format!("delete from {table} where a = {a} returning -n"),
        // To another key, which may be taken.
        1 => format!("update {table} set a = {b} where a = {a} returning 0"),
        2 => format!("insert into {table} as t values ({a}, 1) on conflict do nothing returning 1"),
        3 => format!(
            "insert into {table} as t values ({a}, 1) on conflict (a) do update set n = t.n + 1, \
             a = {b} returning 1"
        ),
        _ => {
            format!("insert into {table} as t values ({a}, 1) on conflict (a) {update} returning 1")
        }
    };
    let moves = sql.contains(&format!("a = {b} "));
    let answer = c.query(&sql);
    if let Some(e) = answer.iter().find(|l| l.starts_with("error")) {
        assert!(moves && e.contains("23505"), "{sql}: {e}");
        return 0;
    }
    let row = answer.iter().find_map(|l| l.strip_prefix("row "));
    row.map_or(0, |n| n.parse().unwrap())
}

/// At READ COMMITTED no upsert of a key fails, whoever inserts, moves or deletes it meanwhile, and
/// each counts once.
#[test]
fn upserts_lose_nothing() {
    let server = server::start(pscale_gateway::Settings::default());
    let login = || Client::login(&server.addr, &[("database", "o")]).unwrap();
    let mut admin = login();
    admin.query("create table keyed (a int primary key, n int)");
    admin.query("create table entries (a int unique, n int)");
    let mut sessions: Vec<Client> = (0..4).map(|_| login()).collect();
    for seed in 0..200_u64 {
        let table = ["keyed", "entries"][seed as usize % 2];
        assert!(rows(&admin.query(&format!("delete from {table}"))).is_some());
        let sum: i64 = std::thread::scope(|all| {
            let mut running = Vec::new();
            for (i, c) in (0..).zip(&mut sessions) {
                let mut rng = Rng(seed * 100 + i);
                running.push(all.spawn(move || {
                    let one = |_| upsert(c, table, &mut rng);
                    (0..12).map(one).sum::<i64>()
                }));
            }
            running.into_iter().map(|r| r.join().unwrap()).sum()
        });
        let left = rows(&admin.query(&format!("select coalesce(sum(n), 0) from {table}")));
        assert_eq!(left.unwrap(), [sum.to_string()], "{table}, {seed}");
        let twice = format!("select a from {table} group by a having count(*) > 1");
        assert_eq!(rows(&admin.query(&twice)).unwrap(), [""; 0]);
    }
}

/// One statement of [`merges_lose_nothing`]: what it adds to the sum of all counts.
fn merge(c: &mut Client, table: &str, rng: &mut Rng) -> i64 {
    let a = rng.below(4);
    let (b, other) = ((a + 1 + rng.below(3)) % 4, rng.below(4));
    let alone = match rng.below(4) {
        0 => format!("when not matched by source and t.a = {other} then delete"),
        1 => format!("when not matched by source and t.a = {other} then update set n = t.n + 1"),
        _ => String::new(),
    };
    let absent = match rng.below(4) {
        0 => "when not matched then do nothing",
        _ => "when not matched then insert values (s.a, s.d)",
    };
    let sql = format!(
        "with m as (merge into {table} t using (values ({a}, 1), ({b}, 10)) s (a, d) on t.a = s.a \
         when matched and t.n > 40 then delete when matched and t.n % 7 = 0 then do nothing \
         when matched then update set n = t.n + s.d {alone} {absent} \
         returning merge_action() as did, t.n, coalesce(s.d, 1) as d) \
         select coalesce(sum(case did when 'DELETE' then -n else d end), 0) from m"
    );
    let answer = c.query(&sql);
    if let Some(e) = answer.iter().find(|l| l.starts_with("error")) {
        // Another inserts the same key, or has rows in another order.
        assert!(
            ["23505", "40P01"].iter().any(|c| e.contains(c)),
            "{sql}: {e}"
        );
        return 0;
    }
    let row = answer.iter().find_map(|l| l.strip_prefix("row "));
    row.map_or(0, |n| n.parse().unwrap())
}

/// At READ COMMITTED each merge counts once in the rows that it says it changed, whoever changes or
/// deletes them meanwhile.
#[test]
fn merges_lose_nothing() {
    let server = server::start(pscale_gateway::Settings::default());
    let login = || Client::login(&server.addr, &[("database", "o")]).unwrap();
    let mut admin = login();
    admin.query("create table keyed (a int primary key, n int)");
    admin.query("create table entries (a int unique, n int)");
    let mut sessions: Vec<Client> = (0..4).map(|_| login()).collect();
    for c in &mut sessions {
        c.query("set deadlock_timeout = '5ms'");
    }
    let mut counted = 0;
    for seed in 0..200_u64 {
        let table = ["keyed", "entries"][seed as usize % 2];
        assert!(rows(&admin.query(&format!("delete from {table}"))).is_some());
        let sums: Vec<i64> = std::thread::scope(|all| {
            let mut running = Vec::new();
            for (i, c) in (0..).zip(&mut sessions) {
                let mut rng = Rng(seed * 100 + i);
                running.push(all.spawn(move || {
                    let one = |_| merge(c, table, &mut rng);
                    (0..12).map(one).collect::<Vec<i64>>()
                }));
            }
            let all = running.into_iter().flat_map(|r| r.join().unwrap());
            all.collect()
        });
        counted += sums.iter().filter(|n| **n != 0).count();
        let left = rows(&admin.query(&format!("select coalesce(sum(n), 0) from {table}")));
        let sum = sums.iter().sum::<i64>().to_string();
        assert_eq!(left.unwrap(), [sum], "{table}, {seed}");
    }
    assert!(
        counted > 4_000,
        "only {counted} of 9,600 merges did anything"
    );
}

/// Rows that are not inserted leave no lock, so statements that meet the same ones in another order
/// never wait for each other.
#[test]
fn rows_left_alone_hold_nothing() {
    let server = server::start(pscale_gateway::Settings::default());
    let login = || Client::login(&server.addr, &[("database", "o")]).unwrap();
    let mut admin = login();
    admin.query("create table people (id int primary key, mail int unique)");
    admin.query("insert into people values (1, 1), (2, 2), (3, 3), (4, 4), (5, 5), (6, 6)");
    std::thread::scope(|all| {
        for i in 0..4 {
            let mut c = login();
            all.spawn(move || {
                let mut rng = Rng(i);
                for _ in 0..100 {
                    // New ids, in any order, and no new mail.
                    let row = |_| format!("({}, {})", 10 + rng.below(6), 1 + rng.below(6));
                    let rows: Vec<String> = (0..6).map(row).collect();
                    let sql = format!(
                        "insert into people values {} on conflict do nothing",
                        rows.join(", ")
                    );
                    assert_eq!(c.query(&sql), ["done INSERT 0 0", "ready I"]);
                }
            });
        }
    });
}
