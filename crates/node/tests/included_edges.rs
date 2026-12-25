//! Conditions on included columns on a running node: rows that the index knows do not pass are not read, and
//! writes that no search would find are not held against it.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;
#[path = "support/searching.rs"]
#[allow(dead_code)]
mod searching;

use std::sync::Arc;
use std::time::Duration;

use client::Client;
use pscale_blob::{MemStore, TokioTimer};
use running::directory;
use searching::{ask, done, login, start, stop, until};

fn store() -> MemStore {
    MemStore::new(Arc::new(TokioTimer::new()), 1)
}

/// Rows with a word, a place and a number from 0 to 9, among others with neither word nor place near. `far` is
/// a zero to divide by where the number is 9.
fn filled(c: &mut Client) {
    done(
        c,
        "create table t (id int primary key, far int, body text, w tsvector, v vector(2), n int, tag text)",
    );
    done(
        c,
        "insert into t select i, (i % 10 <> 9)::int, 'cat ' || i, 'cat', format('[%s,0]', i)::vector, i % 10, 'tag' || i % 10 from generate_series(0, 499) i",
    );
    done(
        c,
        "insert into t select i, 1, 'dog', 'dog', format('[%s,1]', i)::vector, 5, 'tag5' from generate_series(500, 4999) i",
    );
    for of in ["gin (w)", "bm25 (body)", "hnsw (v vector_l2_ops)"] {
        let (method, _) = of.split_once(' ').unwrap();
        let with = match method {
            "bm25" => " with (text_config = simple)",
            _ => "",
        };
        done(
            c,
            &format!("create index {method}_i on t using {of} include (n, tag){with}"),
        );
        until(c, &format!("{method}_i"), "ready");
    }
}

/// Conditions on what is included with how many rows with the word pass. A test of so many values is done
/// after a division, so who reads a row with the number 9 fails.
const TOLD: [(&str, usize); 4] = [
    ("n in (3, 10, 11, 12, 13, 14, 15, 16, 17, 18)", 50),
    (
        "n = any (array[1, null, 3, 14, 15, 16, 17, 18, 19, 20])",
        100,
    ),
    (
        "tag in ('tag3', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j')",
        50,
    ),
    (
        "(n = 2 or n = 4 or n = 10 or n = 11 or n = 12 or n = 13 or n = 14 or n = 15)",
        100,
    ),
];

const SEARCHES: [&str; 3] = [
    "select id from t where w @@ 'cat' and 1 / far = 1 and COND",
    "select id from t where 1 / far = 1 and COND order by body <@> to_bm25query('cat', 'bm25_i') limit 30",
    "select id from t where 1 / far = 1 and COND order by v <-> '[0,0]' limit 30",
];

#[test]
fn rows_that_the_index_tells_do_not_pass_are_not_read() {
    let data = directory("included-read");
    let running = start(&data, Some(&store()));
    let c = &mut login(&running);
    filled(c);
    for (n, sql) in SEARCHES.iter().enumerate() {
        for (cond, passing) in TOLD {
            let want = if n == 0 { passing } else { 30 };
            let sql = sql.replace("COND", cond);
            let found = ask(c, &sql).map(|rows| rows.len());
            assert_eq!(found, Ok(want), "{sql}");
            // The index cannot tell this, so the rows are read.
            let sql = sql.replace("n = ", "n + 0 = ");
            let sql = sql
                .replace("n in", "n + 0 in")
                .replace("tag in", "tag || '' in");
            let told = ask(c, &sql).unwrap_err();
            assert!(told.contains("22012"), "{sql}: {told}");
        }
    }
    // Own rows are asked the same.
    done(
        c,
        "begin; insert into t values (9001, 0, 'cat', 'cat', '[0,0]', 9, 'tag9'), (9002, 1, 'cat', 'cat', '[0,0]', 3, 'tag3')",
    );
    for (sql, want) in SEARCHES.iter().zip([51, 30, 30]) {
        let found = ask(c, &sql.replace("COND", TOLD[0].0)).unwrap();
        assert_eq!(found.len(), want, "{sql}");
        assert!(found.contains(&"9002".into()), "{sql}");
    }
    done(c, "rollback");
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// AC-122: rows are looked up only where the index does not have all that is read of them.
#[test]
fn rows_that_the_index_has_are_not_looked_up() {
    let data = directory("included-made");
    let running = start(&data, Some(&store()));
    let c = &mut login(&running);
    filled(c);
    let ran = |c: &mut Client, sql: &str| {
        let explain = "explain (costs off, analyze, timing off, summary off)";
        let ran = ask(c, &format!("{explain} {sql}")).unwrap();
        let scan = ran
            .iter()
            .find(|l| l.contains(" using gin_i on t "))
            .cloned();
        scan.unwrap_or_else(|| panic!("{sql}: {ran:#?}"))
    };
    let made = [
        ("select count(*) from t where w @@ 'cat'", "500"),
        (
            "select sum(n) from t where w @@ 'cat' and tag = 'tag3'",
            "150",
        ),
        ("select max(tag) from t where w @@ 'cat' and n < 4", "tag3"),
        (
            "select max(id) from t where w @@ 'cat' and n = 4 and tag > ''",
            "494",
        ),
        ("select max(id) from t where w @@ 'cat' and n <> 9", "498"),
    ];
    let all = |c: &mut Client, way: &str| {
        for (sql, want) in made {
            assert_eq!(ask(c, sql).unwrap(), [want], "{sql}");
            let scan = ran(c, sql);
            assert!(scan.contains(way), "{sql}: {scan}");
        }
    };
    all(c, "Index Only Scan");
    let far = "select sum(far) from t where w @@ 'cat'";
    assert!(ran(c, far).contains("Index Scan"));
    // Its own rows, and one with a text that is longer than an index keeps.
    done(
        c,
        "begin; update t set n = n + 1 where id = 4; update t set n = 4 where id = 4",
    );
    all(c, "Index Only Scan");
    done(c, "update t set tag = repeat('long', 300) where id = 9");
    let longest = "select max(length(tag)) from t where w @@ 'cat'";
    assert_eq!(ask(c, longest).unwrap(), ["1200"]);
    assert!(ran(c, longest).contains("Index Scan"));
    assert!(ran(c, made[0].0).contains("Index Only Scan"));
    done(c, "rollback; set enable_indexonlyscan = off");
    all(c, "Index Scan");
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// AC-124: each looks for the rows with a word and a number of its own, and writes one with the number of
/// the other, or with one that neither looks for.
#[test]
fn only_writes_that_pass_the_condition_meet_a_search() {
    let data = directory("included-skew");
    let running = start(&data, Some(&store()));
    let c = &mut login(&running);
    filled(c);
    let by_word = "select id from t where w @@ 'cat' and n = KEY";
    let by_count = "select tag, sum(id) from t where w @@ 'cat' and n = KEY group by tag";
    let by_rank =
        "select id from t where n = KEY order by body <@> to_bm25query('cat', 'bm25_i') limit 3";
    let by_place = "select id from t where n = KEY order by v <-> '[0,0]' limit 3";
    for (level, sql, numbers, both) in [
        ("serializable", by_word, ["12", "11"], false),
        ("serializable", by_word, ["11", "12"], true),
        ("serializable", by_word, ["13", "14"], true),
        ("serializable", by_word, ["null", "null"], true),
        ("repeatable read", by_word, ["12", "11"], true),
        ("serializable", by_count, ["12", "11"], false),
        ("serializable", by_count, ["11", "12"], true),
        ("serializable", by_rank, ["12", "11"], false),
        ("serializable", by_place, ["12", "11"], false),
    ] {
        let mut two = [login(&running), login(&running)];
        for (c, key) in two.iter_mut().zip(["11", "12"]) {
            done(c, &format!("begin isolation level {level}"));
            let found = ask(c, &sql.replace("KEY", key)).unwrap();
            assert!(found.is_empty(), "{sql}: {found:?}");
        }
        let mut ended = Vec::new();
        for (c, (id, n)) in two.iter_mut().zip([9001, 9002].into_iter().zip(numbers)) {
            let insert = format!("insert into t values ({id}, 1, 'cat', 'cat', '[0,0]', {n}, 'x')");
            let answer = ask(c, &insert);
            ended.push(answer.and_then(|_| ask(c, "commit")));
        }
        let what = format!("{level} {sql} {numbers:?}: {ended:?}");
        assert_eq!(ended.iter().all(Result::is_ok), both, "{what}");
        let failed: Vec<_> = ended.into_iter().filter_map(Result::err).collect();
        assert!(failed.iter().all(|e| e.contains("40001")), "{what}");
        done(c, "delete from t where id > 9000");
    }
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// AC-107, AC-124: each looks for some rows, all of which the index can make, and takes one of them away.
#[test]
fn who_takes_a_row_away_meets_the_search_that_found_it() {
    let data = directory("included-gone");
    let running = start(&data, Some(&store()));
    let c = &mut login(&running);
    filled(c);
    let row = "insert into t select i, 1, 'cat ' || i, 'cat', format('[%s,0]', i)::vector, 1, 'tag1' from unnest(array[1, 11]) i";
    let from = "from t where w @@ 'cat'";
    let searches = [
        format!("select count(*) {from}"),
        format!("select id {from} order by id limit 2"),
        format!("select sum(n) {from} and n = 1"),
        format!("select tag, count(*) {from} and tag = 'tag1' group by tag"),
    ];
    let takes = [
        "delete from t where id = ID",
        "update t set w = 'dog', n = 8, tag = 'x' where id = ID",
    ];
    // Whether both search before one writes.
    let ways = [true, false].map(|first| (first, "serializable", false));
    for (first, level, both) in ways.into_iter().chain([(true, "repeatable read", true)]) {
        for (search, take) in searches.iter().flat_map(|s| takes.map(|t| (s, t))) {
            let mut two = [login(&running), login(&running)];
            for c in &mut two {
                done(c, &format!("begin isolation level {level}"));
                ask(c, "select id from t where id = 4000").unwrap();
                if first {
                    ask(c, search).unwrap();
                }
            }
            let mut ended = Vec::new();
            for (c, id) in two.iter_mut().zip(["1", "11"]) {
                let found = if first { Ok(vec![]) } else { ask(c, search) };
                let answer = found.and_then(|_| ask(c, &take.replace("ID", id)));
                ended.push(answer);
            }
            for (c, ended) in two.iter_mut().zip(&mut ended) {
                if ended.is_ok() {
                    *ended = ask(c, "commit");
                }
            }
            let what = format!("{level} {first} {search} {take}: {ended:?}");
            assert_eq!(ended.iter().all(Result::is_ok), both, "{what}");
            assert!(ended.iter().any(Result::is_ok), "{what}");
            let failed: Vec<_> = ended.into_iter().filter_map(Result::err).collect();
            assert!(failed.iter().all(|e| e.contains("40001")), "{what}");
            drop(two);
            done(c, "delete from t where id in (1, 11)");
            done(c, row);
        }
    }
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// `FOR UPDATE` of rows of which the index has all that is asked for: each is locked, and looked at as it is then.
#[test]
fn rows_that_the_index_finds_are_locked() {
    let data = directory("included-locks");
    let running = start(&data, Some(&store()));
    let (c, other) = (&mut login(&running), &mut login(&running));
    filled(c);
    let of = "from t where w @@ 'cat' and n = 1 and id < 30";
    let rows = |c: &mut Client, how: &str| ask(c, &format!("select id, n {of} for update {how}"));
    let sorted = |rows: Result<Vec<String>, String>| {
        let mut rows = rows.unwrap();
        rows.sort_unstable();
        rows
    };
    let explain = format!(
        "explain (analyze, costs off, timing off, summary off) select id, n {of} for update"
    );
    let ran = ask(c, &explain).unwrap().join("\n");
    // What the condition is about is read, to be looked at again.
    assert!(ran.contains("Index Scan using gin_i"), "{ran}");
    assert_eq!(sorted(rows(c, "")), ["1 | 1", "11 | 1", "21 | 1"]);
    // One goes out of the condition, one stays in it with another word, one is gone.
    done(
        other,
        "begin; update t set n = 2 where id = 1; update t set body = 'x' where id = 11; delete from t where id = 21",
    );
    assert!(rows(c, "skip locked").unwrap().is_empty());
    assert!(rows(c, "nowait").unwrap_err().contains("55P03"));
    c.send(
        b'Q',
        &[format!("select id, n {of} for update").as_bytes(), &[0]].concat(),
    );
    assert!(!c.answers(Duration::from_millis(200)));
    done(other, "commit");
    let found: Vec<_> = c.until_ready();
    let found: Vec<_> = found.iter().filter(|r| r.starts_with("row")).collect();
    assert_eq!(found, ["row 11 | 1"]);
    // At one snapshot a row that changed is refused.
    done(c, "begin isolation level repeatable read");
    assert_eq!(ask(c, "select n from t where id = 11").unwrap(), ["1"]);
    done(other, "update t set tag = 'y' where id = 11");
    assert!(rows(c, "").unwrap_err().contains("40001"));
    done(c, "rollback");
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}
