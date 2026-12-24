//! Definitions among random writers (AC-94): sessions write rows at every level while others make
//! indexes, replace a table and race for names. Whatever the order, an index holds exactly its
//! table's rows, a name is one relation and a table replaced by one commit is never seen missing
//! or empty. Each runs against a server that `start` makes: its address, and what keeps it up.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::thread;

use pscale_sim::Entropy;

use crate::client::Client;

const COLUMNS: [&str; 3] = ["a", "b", "a, b"];
const KEYS: u64 = 40;
/// Errors that a retry cures.
const RETRY: [&str; 3] = ["40001", "40P01", "23505"];

fn login(addr: &str) -> Client {
    Client::login(addr, &[("database", "o")]).unwrap()
}

/// The code of the error in an answer.
fn error(answer: &[String]) -> Option<&String> {
    answer.iter().find(|l| l.starts_with("error"))
}

fn rows(answer: &[String]) -> Vec<&str> {
    assert_eq!(error(answer), None);
    let rows = answer.iter().filter_map(|l| l.strip_prefix("row "));
    rows.collect()
}

fn done(c: &mut Client, sql: &str) {
    let answer = c.query(sql);
    assert_eq!(error(&answer), None, "{sql}");
}

/// Whether `sql` was done, rather than refused with one of `codes`.
fn tried(c: &mut Client, sql: &str, codes: &[&str]) -> bool {
    let answer = c.query(sql);
    is_done(&answer, sql, codes)
}

fn is_done(answer: &[String], sql: &str, codes: &[&str]) -> bool {
    let Some(e) = error(answer) else {
        return true;
    };
    assert!(codes.iter().any(|code| e.contains(code)), "{sql}: {e}");
    false
}

/// Writes that each writer prepares once, so that their plans are older than the indexes.
const PREPARED: [&str; 4] = [
    "insert into t select $1::int, $2::int, $3::int where not exists (select 1 from t where k = $1::int)",
    "insert into t values ($1::int, $2::int, $3::int)",
    "update t set a = $2::int, b = $3::int where k = $1::int",
    "delete from t where k = $1::int and a <> $2::int and b <> $3::int",
];

fn prepare(c: &mut Client) {
    for (n, sql) in PREPARED.iter().enumerate() {
        c.send(b'P', format!("w{n}\0{sql}\0\0\0").as_bytes());
        c.send(b'S', b"");
        assert_eq!(error(&c.until_ready()), None, "{sql}");
    }
}

/// Whether a random write was done, half of them prepared ones.
fn wrote_one(c: &mut Client, rng: &mut Entropy) -> bool {
    if rng.below(2) == 0 {
        return tried(c, &write(rng), &RETRY);
    }
    let n = rng.below(PREPARED.len() as u64);
    let mut bind = format!("\0w{n}\0\0\0\0\u{3}").into_bytes();
    for v in [rng.below(KEYS), rng.below(5), rng.below(5)] {
        let v = v.to_string();
        bind.extend((v.len() as u32).to_be_bytes());
        bind.extend(v.as_bytes());
    }
    bind.extend([0, 0]);
    c.send(b'B', &bind);
    c.send(b'E', &[0; 5]);
    c.send(b'S', b"");
    is_done(&c.until_ready(), PREPARED[n as usize], &RETRY)
}

fn write(rng: &mut Entropy) -> String {
    let (k, a, b) = (rng.below(KEYS), rng.below(5), rng.below(5));
    match rng.below(6) {
        0 | 1 => {
            let there = format!("select 1 from t where k = {k}");
            format!("insert into t select {k}, {a}, {b} where not exists ({there})")
        }
        2 => format!("insert into t values ({k}, {a}, {b})"),
        3 => format!("update t set a = {a}, b = {b} where k = {k}"),
        // Through whichever index there is by now, moving rows in it.
        4 => format!("update t set a = a + 1 - 5 * (a / 4) where b = {b}"),
        _ => format!("delete from t where a = {a} and k % 3 = 0"),
    }
}

/// Random statements, some in blocks, until told to stop.
fn writer(mut c: Client, seed: u64, levels: &[&str], stop: &AtomicBool, wrote: &AtomicU64) {
    let mut rng = Entropy::new(seed);
    done(&mut c, "set deadlock_timeout = '5ms'");
    prepare(&mut c);
    while !stop.load(SeqCst) {
        if rng.below(3) == 0 {
            if wrote_one(&mut c, &mut rng) {
                wrote.fetch_add(1, SeqCst);
            }
            continue;
        }
        let level = levels[rng.below(levels.len() as u64) as usize];
        done(&mut c, &format!("begin isolation level {level}"));
        // An older snapshot than the index that may come before the first write.
        done(&mut c, "select count(*) from t");
        let n = 1 + rng.below(3);
        let good = (0..n).all(|_| wrote_one(&mut c, &mut rng));
        let commit = good && rng.below(5) > 0;
        if tried(&mut c, if commit { "commit" } else { "rollback" }, &RETRY) && commit {
            wrote.fetch_add(1, SeqCst);
        }
    }
}

/// The rows an index gives are those of the table.
fn agrees(c: &mut Client, columns: &str) {
    for v in 0..5 {
        let (by_index, by_table) = match columns {
            "a, b" => (
                format!("a = {v} and b >= 2"),
                format!("a + 0 = {v} and b + 0 >= 2"),
            ),
            one => (format!("{one} = {v}"), format!("{one} + 0 = {v}")),
        };
        let mut all = [by_index, by_table].map(|test| {
            let answer = c.query(&format!("select k, a, b from t where {test} order by k"));
            rows(&answer).into_iter().map(String::from).collect()
        });
        let [by_index, by_table]: &mut [Vec<String>; 2] = &mut all;
        assert_eq!(by_index, by_table, "{columns} at {v}");
    }
}

pub fn an_index_made_among_writers_holds_exactly_the_tables_rows<S>(
    levels: &'static [&'static str],
    start: impl Fn() -> (String, S),
) {
    for seed in 1..=3 {
        let (server, _up) = start();
        let mut admin = login(&server);
        done(
            &mut admin,
            "create table t (k int primary key, a int, b int)",
        );
        let (stop, wrote) = (Arc::<AtomicBool>::default(), Arc::<AtomicU64>::default());
        let writers: Vec<_> = (0..5)
            .map(|n| {
                let (stop, wrote) = (Arc::clone(&stop), Arc::clone(&wrote));
                let c = login(&server);
                thread::spawn(move || writer(c, seed * 100 + n, levels, &stop, &wrote))
            })
            .collect();
        // Each waits for those who wrote before, and those who come after wait for it.
        for (n, columns) in COLUMNS.iter().cycle().take(9).enumerate() {
            let before = wrote.load(SeqCst);
            done(&mut admin, &format!("create index i{n} on t ({columns})"));
            agrees_at_one_moment(&mut admin, columns);
            if let Some(gone) = n.checked_sub(2) {
                done(&mut admin, &format!("drop index i{gone}"));
                agrees_at_one_moment(&mut admin, COLUMNS[gone % 3]);
            }
            while wrote.load(SeqCst) < before + 10 && !writers.iter().any(|w| w.is_finished()) {
                thread::yield_now();
            }
        }
        stop.store(true, SeqCst);
        for w in writers {
            w.join().unwrap();
        }
        assert!(wrote.load(SeqCst) >= 90, "too few writes");
        for columns in COLUMNS {
            agrees(&mut admin, columns);
        }
    }
}

/// [`agrees`] while others write: under one snapshot.
fn agrees_at_one_moment(c: &mut Client, columns: &str) {
    done(c, "begin isolation level repeatable read");
    agrees(c, columns);
    done(c, "commit");
}

pub fn a_table_replaced_by_one_commit_is_never_missing_or_empty<S>(
    start: impl Fn() -> (String, S),
) {
    let (server, _up) = start();
    let mut admin = login(&server);
    done(&mut admin, "create table r (k int primary key, n int)");
    done(&mut admin, "insert into r values (0, 0)");
    let stop = Arc::<AtomicBool>::default();
    let seen = Arc::<AtomicU64>::default();
    let readers: Vec<_> = (0..4)
        .map(|_| {
            let (mut c, stop, seen) = (login(&server), Arc::clone(&stop), Arc::clone(&seen));
            thread::spawn(move || {
                let mut last = 0;
                while !stop.load(SeqCst) {
                    let answer = c.query("select n from r");
                    let got = rows(&answer);
                    assert_eq!(got.len(), 1, "{got:?}");
                    let n: i32 = got[0].parse().unwrap();
                    assert!(n >= last, "{n} after {last}");
                    last = n;
                    seen.fetch_add(1, SeqCst);
                }
            })
        })
        .collect();
    for n in 1..=60 {
        let before = seen.load(SeqCst);
        done(&mut admin, "begin");
        done(&mut admin, "drop table r");
        done(&mut admin, "create table r (k int primary key, n int)");
        done(&mut admin, &format!("insert into r values ({n}, {n})"));
        done(&mut admin, "commit");
        while seen.load(SeqCst) < before + 4 && !readers.iter().any(|r| r.is_finished()) {
            thread::yield_now();
        }
    }
    stop.store(true, SeqCst);
    for r in readers {
        r.join().unwrap();
    }
}

/// A commit may be refused with one of `lost`, and then made nothing.
pub fn of_those_who_create_one_name_one_does<S>(
    lost: &'static [&str],
    start: impl Fn() -> (String, S),
) {
    const NAMES: u64 = 25;
    let (server, _up) = start();
    let made: Arc<[AtomicU64; NAMES as usize]> = Arc::new(std::array::from_fn(|_| 0.into()));
    let racers: Vec<_> = (0..4)
        .map(|me| {
            let (mut c, made) = (login(&server), Arc::clone(&made));
            thread::spawn(move || {
                let mut rng = Entropy::new(me);
                for n in 0..NAMES {
                    done(&mut c, "begin");
                    // The one who waited is told of the table, or of the row that names it.
                    let sql = format!("create table n{n} (k int primary key, who int)");
                    let mine = tried(&mut c, &sql, &["42P07", "23505"]);
                    if !mine || rng.below(4) == 0 {
                        done(&mut c, "rollback");
                        continue;
                    }
                    done(&mut c, &format!("insert into n{n} values (1, {me})"));
                    if tried(&mut c, "commit", lost) {
                        made[n as usize].fetch_add(1, SeqCst);
                    }
                }
            })
        })
        .collect();
    for r in racers {
        r.join().unwrap();
    }
    let mut c = login(&server);
    for (n, made) in made.iter().enumerate() {
        let made = made.load(SeqCst);
        assert!(made <= 1, "n{n} was made {made} times");
        let answer = c.query(&format!("select count(*) from n{n}"));
        match made {
            0 => assert!(error(&answer).unwrap().contains("42P01")),
            _ => assert_eq!(rows(&answer), ["1"], "n{n}"),
        }
    }
}
