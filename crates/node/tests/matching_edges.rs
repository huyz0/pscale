//! `@@` where its index does not serve, and where the statement is not to go on.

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
use running::directory;
use searching::{ask, config, crowd, done, login, start, start_as, start_with, stop, until};

fn store() -> MemStore {
    MemStore::new(Arc::new(TokioTimer::new()), 1)
}

const TABLE: &str =
    "create table t (id int primary key, v tsvector, far int default 1, pad text default '')";
const INDEX: &str = "create index i on t using gin (v)";

/// Rows `from..to` with a word of their own, `rare` in each hundredth and `all` in each.
fn fill(c: &mut Client, from: u32, to: u32) {
    done(
        c,
        &format!(
            "insert into t select i, to_tsvector('simple', 'all w' || i || case when i % 100 = 7 then ' rare' else '' end) from generate_series({from}, {to} - 1) i"
        ),
    );
}

fn filled(c: &mut Client) {
    done(c, TABLE);
    fill(c, 0, 1000);
    done(c, "update t set far = 0 where id = 900");
}

/// Whether the rows with `query` came by the index: that they are the right ones is seen here.
fn by_index(c: &mut Client, query: &str) -> bool {
    let sql = |cond: &str| format!("select id from t where {cond} and v @@ {query} order by id");
    done(c, "savepoint near");
    done(c, "set local enable_indexscan = off");
    let right = ask(c, &sql("true")).unwrap();
    done(c, "rollback to near");
    assert_eq!(ask(c, &sql("true")).unwrap(), right, "{query}");
    // Only who looks at another row divides by zero, and does so first as that costs least.
    let answer = ask(c, &sql("1 / far is not null"));
    match answer {
        Ok(rows) => {
            assert_eq!(rows, right);
            true
        }
        Err(e) => {
            assert!(e.contains("22012"), "{e}");
            done(c, "rollback to near");
            false
        }
    }
}

/// AC-108: no store, no index yet in the transaction's catalog, one that it made itself, and one that is
/// gone.
#[test]
fn an_index_that_does_not_serve_is_done_without() {
    let data = directory("matching-none");
    let running = start(&data, None);
    let mut c = login(&running);
    filled(&mut c);
    done(&mut c, INDEX);
    done(&mut c, "begin");
    assert!(!by_index(&mut c, "'rare'"));
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();

    let running = start(&data, Some(&store()));
    let mut c = login(&running);
    filled(&mut c);
    let mut early = login(&running);
    done(&mut early, "begin isolation level repeatable read");
    assert_eq!(ask(&mut early, "select count(*) from t").unwrap(), ["1000"]);
    done(&mut c, "begin");
    done(&mut c, INDEX);
    assert!(!by_index(&mut c, "'rare'"));
    done(&mut c, "rollback");
    done(&mut c, INDEX);
    until(&mut c, "i", "ready");
    done(&mut c, "begin");
    assert!(by_index(&mut c, "'rare'"));
    assert!(!by_index(&mut early, "'rare'"));
    done(&mut early, "rollback; begin");
    // Dropped in this transaction, and for all.
    done(&mut c, "drop index i");
    assert!(!by_index(&mut c, "'rare'"));
    done(&mut c, "rollback");
    done(&mut c, "drop index i");
    done(&mut c, "begin");
    assert!(!by_index(&mut early, "'rare'"));
    assert!(!by_index(&mut c, "'rare'"));
    drop((c, early));
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// Which queries say of which rows: not one that a row without its words meets, nor one that most meet.
#[test]
fn a_query_that_says_little_is_left_to_a_scan() {
    let data = directory("matching-queries");
    let running = start(&data, Some(&store()));
    let mut c = login(&running);
    filled(&mut c);
    done(&mut c, INDEX);
    until(&mut c, "i", "ready");
    done(&mut c, "begin");
    for (query, by) in [
        ("'rare'", true),
        ("'rare & !w7'", true),
        ("'rare <-> w7'", true),
        ("'w7 | w8 | w9'", true),
        ("'w12:*'", true),
        ("'rare:A'", true),
        ("'none'", true),
        ("null", true),
        ("(select 'rare'::tsquery)", true),
        ("'!rare'", false),
        ("'rare | !w7'", false),
        ("''", true),
        ("'all'", false),
        ("'w:*'", false),
    ] {
        assert_eq!(by_index(&mut c, query), by, "{query}");
    }
    // The error is the scan's, and comes only with a row.
    let bad = "select id from t where v @@ ('a b' || (select ''))::tsquery";
    assert!(ask(&mut c, bad).unwrap_err().contains("42601"));
    done(&mut c, "rollback");
    done(&mut c, "delete from t");
    assert_eq!(ask(&mut c, bad).unwrap(), [""; 0]);
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// A transaction that has more than an index is laid over with, or no memory for it, still finds its rows.
#[test]
fn many_own_rows_are_scanned_with_the_others() {
    let data = directory("matching-own");
    let running = start_with(&data, Some(&store()), 256 << 20);
    let mut c = login(&running);
    filled(&mut c);
    done(&mut c, INDEX);
    until(&mut c, "i", "ready");
    done(&mut c, "begin");
    let pads = |c: &mut Client, from: u32| {
        done(
            c,
            &format!(
                "insert into t select i, 'rare', 1, repeat('x', 400000) from generate_series({from}, {from} + 19) i"
            ),
        );
    };
    done(&mut c, "delete from t where id = 7");
    pads(&mut c, 5000);
    assert!(by_index(&mut c, "'rare & !w107'"));
    pads(&mut c, 6000);
    pads(&mut c, 7000);
    assert!(!by_index(&mut c, "'rare & !w107'"));
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// Long keys are counted: a search for many of them has no memory where one for a few has.
#[test]
fn keys_count_against_the_query() {
    let data = directory("matching-keys");
    let mut of = config(&data, Some(&store()));
    (of.data_memory, of.cache.memory) = (256 << 20, 1 << 30);
    of.sql.query_memory = 16 << 20;
    let running = start_as(of);
    let mut c = login(&running);
    done(
        &mut c,
        "create table t (id text primary key, n int, v tsvector, far int)",
    );
    done(
        &mut c,
        "insert into t select repeat('k', 1500) || i, i, (case when i % 2000 = 5 then 'a few' when i % 3 = 1 then 'some' else 'none' end)::tsvector, i from generate_series(0, 39999) i",
    );
    done(&mut c, INDEX);
    until(&mut c, "i", "ready");
    let count =
        |c: &mut Client, cond: &str| ask(c, &format!("select count(*) from t where {cond}"));
    let far = "1 / far is not null and v @@";
    assert_eq!(count(&mut c, &format!("{far} 'few'")).unwrap(), ["20"]);
    assert_eq!(count(&mut c, "v @@ 'some'").unwrap(), ["13326"]);
    let many = count(&mut c, &format!("{far} 'some'"));
    assert!(many.unwrap_err().contains("22012"));
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// If it is others that have the memory for all queries, a search fails, and does not turn into a scan that is
/// slow for a reason nobody sees.
#[test]
fn a_search_without_memory_because_of_others_fails() {
    let data = directory("matching-others");
    let mut of = config(&data, Some(&store()));
    of.sql.all_query_memory = 8 << 20;
    of.cache.memory = 1 << 30;
    let running = start_as(of);
    let mut c = login(&running);
    done(
        &mut c,
        "create table t (id text primary key, v tsvector, far int default 0); insert into t select repeat('k', 500) || i, 'some', 1 from generate_series(1, 500) i; insert into t select i, 'none' from generate_series(1, 1500) i",
    );
    done(&mut c, INDEX);
    until(&mut c, "i", "ready");
    let far = "select count(*) from t where 1 / far is not null and v @@";
    let count = |c: &mut Client, word: &str| ask(c, &format!("{far} '{word}'"));
    assert_eq!(count(&mut c, "some").unwrap(), ["500"]);
    let others = crowd(&running);
    let refused = |e: Result<_, String>| e.unwrap_err().contains("memory for all queries");
    assert!(refused(count(&mut c, "some")));
    done(&mut c, "begin");
    assert_eq!(count(&mut c, "few").unwrap(), ["0"], "a small one goes on");
    done(
        &mut c,
        "insert into t select 'k' || i, repeat('x', 100)::tsvector from generate_series(1, 1000) i",
    );
    assert!(refused(count(&mut c, "few")), "for its own rows");
    drop((others, c));
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// A join that finds rows by their keys reads those, not all that have the word: one of them would fail it.
#[test]
fn a_join_by_key_reads_no_other_rows() {
    let data = directory("matching-joins");
    let running = start_with(&data, Some(&store()), 256 << 20);
    let mut c = login(&running);
    done(
        &mut c,
        "create table t (id int primary key, g int, v tsvector, far int); create index t_g on t (g); create table u (id int primary key)",
    );
    done(
        &mut c,
        "insert into t select i, i, (case when i % 5 = 0 then 'cat' else 'dog' end)::tsvector, i - 1500 from generate_series(0, 1999) i",
    );
    done(&mut c, "insert into u values (5), (6), (2010)");
    done(&mut c, INDEX);
    until(&mut c, "i", "ready");
    let far = "1 / t.far is not null and t.v @@ 'cat'";
    for (sql, rows) in [
        (
            "select t.id from u join t on t.id = u.id where FAR",
            &["5"][..],
        ),
        ("select t.id from u join t on t.g = u.id where FAR", &["5"]),
        ("select t.id from t join u on t.id = u.id where FAR", &["5"]),
        (
            "select u.id from u left join t on t.id = u.id and FAR order by 1",
            &["5", "6", "2010"],
        ),
        (
            "select t.id from t where FAR and exists (select from u where u.id = t.id)",
            &["5"],
        ),
    ] {
        let sql = sql.replace("FAR", far);
        assert_eq!(
            ask(&mut c, &sql).as_deref(),
            Ok(&rows.iter().map(|r| r.to_string()).collect::<Vec<_>>()[..]),
            "{sql}"
        );
    }
    for (sql, rows) in [
        (
            "update t set g = -1 where FAR and id in (select id from u) returning id",
            &["5"][..],
        ),
        (
            "delete from t where FAR and id in (select id from u) returning g",
            &["-1"],
        ),
        (
            "delete from t where FAR and id in (select id from u) returning g",
            &[],
        ),
    ] {
        let found = ask(&mut c, &sql.replace("FAR", far));
        assert_eq!(found.unwrap(), rows, "{sql}");
    }
    // With no key to go by all with the word are read.
    let all = ask(
        &mut c,
        &format!("select t.id from u join t on t.id > u.id where {far}"),
    );
    assert!(all.unwrap_err().contains("22012"));
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// A search that is to end ends soon, in whatever it is (AC-108). To be run by hand in a release build.
#[test]
#[ignore = "a measurement, in a release build"]
#[allow(clippy::print_stdout)]
fn a_search_ends_soon_when_it_is_to_end() {
    let data = directory("matching-stops");
    let store = store();
    let begin = || {
        let mut c = config(&data, Some(&store));
        (c.data_memory, c.cache.memory) = (1 << 30, 2 << 30);
        start_as(c)
    };
    let mut running = begin();
    let mut c = login(&running);
    done(&mut c, TABLE);
    let fill = |c: &mut Client, from: u32, to: u32| {
        done(
            c,
            &format!(
                "insert into t select i, to_tsvector('simple', 'all ' || i % 17 || ' ' || i % 1009 || ' ' || i % 997 || ' w' || i) from generate_series({from}, {to} - 1) i"
            ),
        );
    };
    for from in (0..1_000_000).step_by(50_000) {
        fill(&mut c, from, from + 50_000);
    }
    done(&mut c, INDEX);
    until(&mut c, "i", "ready");
    let mut worst = Duration::ZERO;
    let mut next = 1_000_000;
    // Few rows of many looked at, too.
    let few = "'all & !(0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 14 | 15)'";
    for query in ["'all & 3'", "'w1:*'", "'1:* | 2:* | 3:*'", few, "'all'"] {
        let sql = format!("select count(*) from t where v @@ {query}");
        let begun = Instant::now();
        println!(
            "{query}: {:?} {:?}",
            ask(&mut c, &sql).unwrap(),
            begun.elapsed()
        );
        for state in ["warm", "behind", "opening"] {
            for after in [2_u64, 10, 40] {
                match state {
                    "behind" => {
                        fill(&mut c, next, next + 20_000);
                        next += 20_000;
                    }
                    "opening" => {
                        drop(c);
                        stop(running);
                        running = begin();
                        c = login(&running);
                        ask(&mut c, "select v from t where id = 3").unwrap();
                    }
                    _ => {}
                }
                done(&mut c, &format!("set statement_timeout = {after}"));
                let begun = Instant::now();
                let answer = ask(&mut c, &sql);
                let took = begun.elapsed().saturating_sub(Duration::from_millis(after));
                done(&mut c, "set statement_timeout = 0");
                if let Err(e) = answer {
                    assert!(e.contains("57014"), "{e}");
                    println!("{query} {state}, after {after} ms: {took:?}");
                    worst = worst.max(took);
                }
            }
        }
    }
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
    assert!(worst < Duration::from_millis(100), "{worst:?}");
}

/// `EXPLAIN ANALYZE` shows the way that the run took, each step with its rows.
#[test]
fn a_run_is_explained_by_the_way_it_took() {
    let data = directory("matching-explain");
    let running = start(&data, Some(&store()));
    let mut c = login(&running);
    filled(&mut c);
    done(&mut c, INDEX);
    until(&mut c, "i", "ready");
    let ran = |c: &mut Client, sql: &str| {
        let explain = "explain (costs off, analyze, timing off, summary off)";
        ask(c, &format!("{explain} {sql}")).unwrap()
    };
    let rare = "select id from t where v @@ 'rare'";
    assert_eq!(
        ran(
            &mut c,
            &format!("{rare} and far = 1 and id <> 7 order by pad, id limit 2")
        ),
        [
            "Limit (actual rows=2 loops=1)",
            "  ->  Sort (actual rows=2 loops=1)",
            "        Sort Key: pad, id",
            "        ->  Index Scan using i on t (actual rows=9 loops=1)",
            "              Index Cond: (v @@ '''rare'''::tsquery)",
            "              Filter: ((id <> 7) AND (far = 1))",
            "              Rows Removed by Filter: 1",
        ]
    );
    // Nearly all rows have the word.
    assert_eq!(
        ran(&mut c, "select id from t where v @@ 'all'"),
        [
            "Seq Scan on t (actual rows=1000 loops=1)",
            "  Filter: (v @@ '''all'''::tsquery)",
        ]
    );
    // Another index that turns out to find many was given up.
    done(&mut c, "create index f on t (far)");
    fill(&mut c, 1000, 3000);
    assert_eq!(
        ran(&mut c, &format!("{rare} and far = 1")),
        [
            "Index Scan using i on t (actual rows=30 loops=1)",
            "  Index Cond: (v @@ '''rare'''::tsquery)",
            "  Filter: (far = 1)",
        ]
    );
    // One that finds few was not.
    assert_eq!(
        ran(&mut c, &format!("{rare} and far = 0"))[0],
        "Index Scan using f on t (actual rows=0 loops=1)"
    );
    // By a join's keys the table is read without either.
    let keys = "from (values (7), (107), (108)) k (i) join t on t.id = k.i";
    assert_eq!(
        ran(
            &mut c,
            &format!("select id {keys} where v @@ 'rare' and far = 1")
        ),
        [
            "Hash Join (actual rows=2 loops=1)",
            "  Hash Cond: (\"*VALUES*\".column1 = t.id)",
            "  ->  Values Scan on \"*VALUES*\" (actual rows=3 loops=1)",
            "  ->  Hash (actual rows=2 loops=1)",
            "        ->  Index Scan using t_pkey on t (actual rows=2 loops=1)",
            "              Index Cond: (id = \"*VALUES*\".column1)",
            "              Filter: ((v @@ '''rare'''::tsquery) AND (far = 1))",
            "              Rows Removed by Filter: 1",
        ]
    );
    stop(running);
}

/// A subquery that runs for each row asks the index for the words of that row.
#[test]
fn a_subquery_asks_for_the_words_of_each_row() {
    let data = directory("matching-lateral");
    let running = start(&data, Some(&store()));
    let mut c = login(&running);
    filled(&mut c);
    done(&mut c, INDEX);
    until(&mut c, "i", "ready");
    done(
        &mut c,
        "create table asked (n int primary key, q tsquery, about text);
         insert into asked values (1, 'rare', 'rare'), (2, 'w7 | w8', 'w8'), (3, null, null), (4, 'none', 'none'),
                                  (5, 'w12:* & !w120', 'w12'), (6, 'all', 'all'), (7, 'w900', 'w900')",
    );
    done(&mut c, "begin");
    let by = "1 / far is not null";
    for sql in [
        "select n, (select sum(id) from t where COND and v @@ q) from asked where n <= WHERE order by n",
        "select n, (select min(id) from t where COND and v @@ plainto_tsquery('simple', about)) from asked where n <= WHERE order by n",
        "select n, s.id from asked, lateral (select id from t where COND and v @@ q order by id desc limit 3) s where n <= WHERE order by n, s.id",
        "select n, s.id from asked left join lateral (select id from t where COND and v @@ q order by id limit 2) s on true where n <= WHERE order by n, s.id",
    ] {
        let of = |cond: &str, n: u32| sql.replace("COND", cond).replace("WHERE", &n.to_string());
        done(&mut c, "savepoint near; set local enable_indexscan = off");
        let [all, few] = [7, 5].map(|n| ask(&mut c, &of("true", n)).unwrap());
        assert!(all.len() >= 3, "{all:?}");
        done(&mut c, "rollback to near");
        assert_eq!(ask(&mut c, &of("true", 7)).unwrap(), all, "{sql}");
        // Only a scan sees the row for which this fails.
        assert_eq!(ask(&mut c, &of(by, 5)), Ok(few), "{sql}");
    }
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}
