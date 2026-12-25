//! `@@` through a search index on a running node: the rows are those that a scan of the same transaction
//! finds, and two transactions meet only where one finds what the other writes.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;
#[path = "support/searching.rs"]
#[allow(dead_code)]
mod searching;

use std::sync::Arc;
use std::time::{Duration, Instant};

use client::Client;
use pscale_blob::{MemStore, TokioTimer};
use pscale_sim::Entropy;
use running::directory;
use searching::{ask, done, login, start, start_with, stop, until};

/// A search that fails if it looks at the row whose `far` is 0, as a scan does: of the conditions, the one that
/// costs least is the first.
fn cats(c: &mut Client) -> Result<Vec<String>, String> {
    let sql = "select id from t where 1 / far is not null and v @@ 'cat' order by id";
    ask(c, sql)
}

#[test]
fn an_index_that_serves_is_read_and_one_that_does_not_is_not_missed() {
    let data = directory("matching");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let running = start(&data, Some(&store));
    let mut c = login(&running);
    done(
        &mut c,
        "create table t (id int primary key, v tsvector, far int default 1)",
    );
    done(
        &mut c,
        "insert into t select i, to_tsvector('simple', case when i % 200 = 7 then 'cat ' else '' end || 'w' || i), abs(i - 900) from generate_series(0, 999) i",
    );
    assert!(cats(&mut c).unwrap_err().contains("22012"));
    done(&mut c, "create index i on t using gin (v)");
    until(&mut c, "i", "ready");
    let all = ["7", "207", "407", "607", "807"];
    assert_eq!(cats(&mut c).unwrap(), all);
    // What this transaction did is there, and for no other.
    let mut other = login(&running);
    done(
        &mut c,
        "begin; delete from t where id = 207; insert into t values (2000, 'cat:3'); update t set v = 'dog' where id = 7; update t set v = 'cat cats' where id = 8",
    );
    let mine = ["8", "407", "607", "807", "2000"];
    assert_eq!(cats(&mut c).unwrap(), mine);
    done(
        &mut c,
        "savepoint s; update t set v = null where id = 8; insert into t values (2001, 'cat')",
    );
    assert_eq!(cats(&mut c).unwrap(), ["407", "607", "807", "2000", "2001"]);
    done(&mut c, "rollback to s");
    assert_eq!(cats(&mut c).unwrap(), mine);
    assert_eq!(cats(&mut other).unwrap(), all);
    done(&mut c, "commit");
    assert_eq!(cats(&mut other).unwrap(), mine);
    // A word that most rows have is not looked up.
    done(&mut c, "update t set v = 'cat' where id < 800");
    assert!(cats(&mut c).unwrap_err().contains("22012"));
    drop((c, other));
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// The rows from before a column was added have the words of its default, also once all are written anew.
#[test]
fn an_index_over_an_added_column_has_the_rows_from_before() {
    let data = directory("matching-added");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let running = start(&data, Some(&store));
    let mut c = login(&running);
    for sql in [
        "create table t (id int primary key, far int default 1)",
        "insert into t select i, abs(i - 3) from generate_series(1, 5) i",
        "alter table t add v tsvector default 'cat', add body text default 'Cats, and more'",
        "insert into t select i, abs(i - 900), 'w', 'x' || i from generate_series(100, 999) i",
        "update t set v = 'dog', body = 'dogs' where id = 2",
        "delete from t where id = 3",
        "create index i on t using gin (v)",
        "create index j on t using gin (to_tsvector('english', body))",
    ] {
        done(&mut c, sql);
    }
    let words = |c: &mut Client| {
        let sql = "select id from t where 1 / far is not null and to_tsvector('english', body) @@ 'cat' order by id";
        (cats(c), ask(c, sql))
    };
    let all = |ids: &[&str]| {
        let ids: Vec<String> = ids.iter().map(|i| i.to_string()).collect();
        (Ok(ids.clone()), Ok(ids))
    };
    until(&mut c, "i", "ready");
    until(&mut c, "j", "ready");
    assert_eq!(words(&mut c), all(&["1", "4", "5"]));
    done(&mut c, "begin; update t set far = 2 where id = 4");
    done(&mut c, "insert into t (id) values (6)");
    assert_eq!(words(&mut c), all(&["1", "4", "5", "6"]));
    done(&mut c, "commit");
    // The indexes are made again over the rows as they are stored then.
    done(&mut c, "alter table t alter id type bigint using id + 1");
    done(&mut c, "insert into t (id) values (1)");
    let deadline = Instant::now() + Duration::from_secs(60);
    while words(&mut c) != all(&["1", "2", "5", "6", "7"]) {
        assert!(Instant::now() < deadline, "{:?}", words(&mut c));
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// A text with too many words for a vector fails a search for any word, as it does a scan.
#[test]
fn a_text_that_is_too_long_fails_each_search() {
    let data = directory("matching-long");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let running = start(&data, Some(&store));
    let mut c = login(&running);
    done(
        &mut c,
        "create table t (id int primary key, body text); create index i on t using gin (to_tsvector('english', body))",
    );
    done(
        &mut c,
        "insert into t select i, 'cats ' || i from generate_series(0, 9) i",
    );
    until(&mut c, "i", "ready");
    let find = |c: &mut Client, on: &str| {
        done(c, &format!("set enable_indexscan = {on}"));
        ask(
            c,
            "select id from t where to_tsvector('english', body) @@ to_tsquery('english', 'cat & 3')",
        )
    };
    assert_eq!(find(&mut c, "on").unwrap(), ["3"]);
    done(
        &mut c,
        "insert into t select 902, string_agg('w' || i, ' ') from generate_series(1, 120000) i",
    );
    for on in ["on", "off"] {
        assert!(find(&mut c, on).unwrap_err().contains("54000"), "{on}");
    }
    done(&mut c, "delete from t where id = 902");
    assert_eq!(find(&mut c, "on").unwrap(), ["3"]);
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// AC-107: each looks for a word, and writes a row that has the other's, or one that neither looks for.
#[test]
fn only_transactions_that_find_each_others_rows_meet() {
    let data = directory("matching-skew");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let running = start(&data, Some(&store));
    let mut c = login(&running);
    done(
        &mut c,
        "create table t (id int primary key, v tsvector, body text)",
    );
    done(
        &mut c,
        "insert into t select i, ('w' || i)::tsvector, 'Words' || i from generate_series(0, 1999) i",
    );
    done(
        &mut c,
        "create index i on t using gin (v); create index j on t using gin (to_tsvector('simple', body))",
    );
    until(&mut c, "i", "ready");
    until(&mut c, "j", "ready");
    // Too long to be parsed while the engine waits, so it may have any word.
    let long = "c ".repeat(2_100);
    let cases = [
        ("serializable", "v @@ 'KEY'", ["b", "a"], false),
        ("serializable", "v @@ 'KEY'", [&long, &long], true),
        (
            "serializable",
            "to_tsvector('simple', body) @@ 'KEY'",
            [&long, &long],
            false,
        ),
        ("serializable", "v @@ 'KEY'", ["a", "b"], true),
        ("serializable", "v @@ 'KEY'", ["c", "d"], true),
        ("serializable", "v @@ 'KEY & !w7'", ["b", "a"], false),
        (
            "serializable",
            "to_tsvector('simple', body) @@ 'KEY'",
            ["b", "a"],
            false,
        ),
        (
            "serializable",
            "to_tsvector('simple', body) @@ 'KEY'",
            ["c", "d"],
            true,
        ),
        ("repeatable read", "v @@ 'KEY'", ["b", "a"], true),
    ];
    for (level, cond, words, both) in cases {
        let mut two = [login(&running), login(&running)];
        for (c, key) in two.iter_mut().zip(["a", "b"]) {
            done(c, &format!("begin isolation level {level}"));
            let cond = cond.replace("KEY", key);
            let found = ask(c, &format!("select id from t where {cond}")).unwrap();
            assert!(found.is_empty());
        }
        let mut ended = Vec::new();
        for (c, (id, word)) in two.iter_mut().zip([3001, 3002].into_iter().zip(words)) {
            let answer = ask(
                c,
                &format!("insert into t values ({id}, '{word}', '{word}')"),
            );
            ended.push(answer.and_then(|_| ask(c, "commit")));
        }
        let what = format!("{level} {cond} {words:?}: {ended:?}");
        assert_eq!(ended.iter().all(Result::is_ok), both, "{what}");
        let failed: Vec<_> = ended.into_iter().filter_map(Result::err).collect();
        assert!(failed.iter().all(|e| e.contains("40001")), "{what}");
        done(&mut c, "delete from t where id > 2000");
    }
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

const WORDS: [&str; 10] = [
    "cat", "dogs", "running", "the", "x1", "x2", "x3", "x4", "x5", "x6",
];

/// Of a few rows each of the first words, and most of the last.
fn text(r: &mut Entropy) -> String {
    let of = |r: &mut Entropy| {
        let at = r.below(10).max(r.below(10)).max(r.below(4));
        let word = WORDS[at as usize];
        if r.below(5) == 0 {
            word.to_uppercase()
        } else {
            word.to_string()
        }
    };
    (0..r.below(6)).map(|_| of(r)).collect::<Vec<_>>().join(" ")
}

fn query(r: &mut Entropy, depth: u32) -> String {
    let word = WORDS[r.below(10) as usize];
    if depth == 0 {
        return match r.below(8) {
            0 => "x:*".to_string(),
            1 => format!("{word}:A"),
            2 => format!("{word}:*"),
            _ => word.to_string(),
        };
    }
    let (a, b) = (query(r, depth - 1), query(r, depth - 1));
    match r.below(6) {
        0 => format!("!({a})"),
        1 | 2 => format!("({a}) & ({b})"),
        3 => format!("({a}) | ({b})"),
        4 => format!("({a}) & !({b})"),
        _ => format!("({a}) <-> ({b})"),
    }
}

fn condition(r: &mut Entropy) -> String {
    let depth = r.below(3) as u32;
    let q = query(r, depth);
    match r.below(3) {
        0 => format!("v @@ '{q}'::tsquery"),
        1 => format!("to_tsvector('english', body) @@ to_tsquery('english', '{q}')"),
        _ => format!("to_tsvector('simple', body) @@ to_tsquery('simple', '{q}')"),
    }
}

/// Searches with the indexes and without in one transaction, and compares. Says how many rows were found, and
/// whether no others were looked at.
fn compare(c: &mut Client, open: &mut bool, r: &mut Entropy) -> (usize, bool) {
    let mut cond = condition(r);
    match r.below(5) {
        0 => cond = format!("{cond} and {}", condition(r)),
        1 => cond = format!("({cond}) or ({})", condition(r)),
        2 => cond = format!("{cond} and n < {}", r.below(10)),
        _ => {}
    }
    if !*open && r.below(3) == 0 {
        // An error would end the transaction.
        let answer = ask(
            c,
            &format!("select id from t where 1 / n is not null and {cond}"),
        );
        assert!(answer.is_ok() || answer.clone().unwrap_err().contains("22012"));
        return (0, answer.is_ok());
    }
    let sql = match r.below(6) {
        0 => format!("select count(*), sum(id) from t where {cond}"),
        // Which rows they are says all that is asked for.
        4 => format!("select count(*) from t where {cond}"),
        5 => format!("select id from t where {cond} and id % 3 > 0 order by id desc"),
        1 => format!(
            "select id, n from t where {cond} order by id limit {}",
            1 + r.below(20)
        ),
        _ => format!("select id, n, body from t where {cond} order by n, id"),
    };
    let mut answers = || {
        let by_index = ask(c, &sql)?;
        done(c, "set enable_indexscan = off");
        let by_scan = ask(c, &sql)?;
        done(c, "set enable_indexscan = on");
        Ok::<_, String>((by_index, by_scan))
    };
    match answers() {
        Ok((by_index, by_scan)) => {
            assert_eq!(by_index, by_scan, "{sql}");
            (by_scan.len(), false)
        }
        // A transaction that cannot be serialized may learn so when it reads.
        Err(e) => {
            assert!(*open && e.contains("40001"), "{sql}: {e}");
            done(c, "rollback");
            *open = false;
            (0, false)
        }
    }
}

/// AC-105: whatever the transactions do, whatever goes to files, and whether the index serves, is built or
/// is behind.
fn random(seed: u64) {
    let data = directory(&format!("matching-random-{seed}"));
    let store = MemStore::new(Arc::new(TokioTimer::new()), seed);
    let mut running = start_with(&data, Some(&store), 1 << 20);
    let mut r = Entropy::new(seed);
    let (mut found, mut served) = (0, 0);
    let mut c: Vec<_> = (0..3).map(|_| login(&running)).collect();
    done(
        &mut c[0],
        "create table t (id int primary key, body text, v tsvector, n int, pad text)",
    );
    done(&mut c[0], "insert into t values (-1, 'far', 'far', 0, '')");
    for at in 0..6 {
        let rows: Vec<_> = (0..150)
            .map(|i| {
                let (id, text) = (at * 150 + i, text(&mut r));
                format!("({id}, '{text}', '{text}', {}, '')", 1 + id % 10)
            })
            .collect();
        done(
            &mut c[0],
            &format!("insert into t values {}", rows.join(", ")),
        );
    }
    let names = ["v", "english", "simple"];
    for name in names {
        let key = match name {
            "v" => "v".to_string(),
            config => format!("to_tsvector('{config}', body)"),
        };
        done(
            &mut c[0],
            &format!("create index {name} on t using gin ({key})"),
        );
    }
    let mut open = [false; 3];
    for step in 0..600 {
        let at = r.below(3) as usize;
        // Each has keys of its own, so none waits for another.
        let id = r.below(300) * 3 + at as u64;
        let sql = match r.below(17) {
            0 if !open[at] => {
                let level =
                    ["read committed", "repeatable read", "serializable"][r.below(3) as usize];
                open[at] = true;
                format!("begin isolation level {level}")
            }
            1 if open[at] => "savepoint s".to_string(),
            2 if open[at] => "rollback to s".to_string(),
            0..=2 => {
                open[at] = false;
                ["commit", "commit", "rollback"][r.below(3) as usize].to_string()
            }
            3 => format!("delete from t where id = {id}"),
            4 => format!("update t set body = null, v = null where id = {id}"),
            5 => format!("update t set pad = repeat('x', 3000) where id % 3 = {at} and id < {id}"),
            6 => format!(
                "update t set body = body || ' {0}', v = ('{0}')::tsvector where id % 3 = {at} and {1}",
                text(&mut r),
                condition(&mut r)
            ),
            // Rows found by their words and joined to others.
            7 if r.below(2) == 0 => format!(
                "delete from t using (values ({at}, {id})) k (i, j) where t.id % 3 = k.i and t.id > k.j and {}",
                condition(&mut r)
            ),
            7 => format!(
                "update t set body = t.body || k.w, v = to_tsvector(k.w) from (values ({at}, ' {}')) k (i, w) where t.id % 3 = k.i and {}",
                text(&mut r),
                condition(&mut r)
            ),
            8 | 9 => {
                let text = text(&mut r);
                format!(
                    "delete from t where id = {id}; insert into t values ({id}, '{text}', '{text}', {}, '')",
                    1 + r.below(10)
                )
            }
            _ => {
                let (rows, by_index) = compare(&mut c[at], &mut open[at], &mut r);
                found += rows;
                served += usize::from(by_index);
                continue;
            }
        };
        let answer = c[at].query(&sql);
        if let Some(e) = answer.iter().find(|l| l.starts_with("error")) {
            // No such savepoint, a transaction that cannot be serialized, or no memory until files have some.
            let codes = ["3B001", "40001", "53200"];
            assert!(codes.iter().any(|code| e.contains(code)), "{sql}: {e}");
            c[at].query("rollback");
            open[at] = false;
        }
        if step % 120 == 60 {
            for name in names {
                until(&mut c[0], name, "ready");
            }
        }
        if step % 170 == 169 {
            c.clear();
            stop(running);
            running = start_with(&data, Some(&store), 1 << 20);
            c = (0..3).map(|_| login(&running)).collect();
            open = [false; 3];
        }
    }
    drop(c);
    stop(running);
    assert!(served > 5 && found > 500, "{served} {found}");
    std::fs::remove_dir_all(&data).unwrap();
}

#[test]
fn searches_find_what_scans_of_the_same_transaction_find() {
    random(1);
}

#[test]
fn they_do_so_for_other_seeds() {
    random(2);
    random(3);
}
