//! Texts ranked by bm25 on a running node: the best rows by a search index are those that a scan ranks best.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;
#[path = "support/searching.rs"]
#[allow(dead_code)]
mod searching;

use std::sync::Arc;

use client::Client;
use pscale_blob::{MemStore, TokioTimer};
use pscale_sim::Entropy;
use running::directory;
use searching::{ask, done, login, start, start_with, stop, until};

fn store(seed: u64) -> MemStore {
    MemStore::new(Arc::new(TokioTimer::new()), seed)
}

const TABLE: &str = "create table t (id int primary key, body text, far int default 1)";

/// A thousand rows, of which a scan meets first the one it cannot divide by, each with a word of its own, some with `cats` and more or less of another word.
fn filled(c: &mut Client) {
    done(c, TABLE);
    done(
        c,
        "insert into t select i, 'w' || i || case when i % 100 = 7 then ' cats' else '' end || repeat(' pad', i % 7) from generate_series(0, 999) i",
    );
    done(
        c,
        "insert into t values (2000, null), (2001, ''), (2002, 'the'); update t set far = 0 where id = 0",
    );
}

/// The three best rows for `words`, if the search looks at no other: a scan divides by zero.
fn best(c: &mut Client, words: &str) -> Result<Vec<String>, String> {
    let sql = format!(
        "select id, round((body <@> {words})::numeric, 6) from t where 1 / far is not null order by body <@> {words} limit 3"
    );
    ask(c, &sql)
}

/// Whether [`best`] of an open transaction reads the index: what it finds is what a sort of all rows does.
fn by_index(c: &mut Client, words: &str) -> bool {
    let sql = format!(
        "select id, round((s)::numeric, 6) from (select id, body <@> {words} s from t) r order by s + 0, id limit 3"
    );
    let right = ask(c, &sql).unwrap();
    done(c, "savepoint near");
    let found = best(c, words);
    done(c, "rollback to near");
    match found {
        Ok(mut rows) => {
            // Rows that rank alike come in any order.
            rows.sort_by_key(|r| {
                let (id, score) = r.split_once(" | ").unwrap();
                let score: f64 = score.parse().unwrap();
                ((score * 1e6) as i64, id.parse::<u32>().unwrap())
            });
            assert_eq!(rows, right, "{words}");
            true
        }
        Err(e) => {
            assert!(e.contains("22012"), "{e}");
            false
        }
    }
}

#[test]
fn an_index_ranks_as_the_texts_themselves_do() {
    let data = directory("ranking");
    let running = start(&data, Some(&store(1)));
    let mut c = login(&running);
    filled(&mut c);
    // Without an index the session's configuration reads the texts, which stems.
    let alone = "select id, body <@> 'cat w107' from t order by body <@> 'cat w107', id limit 14";
    let before = ask(&mut c, alone).unwrap();
    assert!(before[0].starts_with("107 | -1"), "{before:?}");
    assert!(before[9].starts_with("307 | -"), "{before:?}");
    assert_eq!(before[10..], ["0 | 0", "1 | 0", "2 | 0", "3 | 0"]);
    assert!(best(&mut c, "'cat'").unwrap_err().contains("22012"));
    done(
        &mut c,
        "create index i on t using bm25 (body) with (text_config = 'english')",
    );
    until(&mut c, "i", "ready");
    assert_eq!(ask(&mut c, alone).unwrap(), before);
    done(&mut c, "begin");
    for words in [
        "'cat w3'",
        "'i:cat w3'::bm25query",
        "to_bm25query('cat w3', 'i')",
        "to_bm25query('cat w3', 'public.i')",
        "to_bm25query('cat w3')",
        "(select 'cat w3')",
        "'w3 w4 w5'",
        "'\"w9 pad\" w3 cats'",
    ] {
        assert!(by_index(&mut c, words), "{words}");
    }
    // Nothing ends a search inside a text, so the phrases of one have 32 words at the most.
    for (phrases, by) in [(16, true), (17, false)] {
        let phrases: Vec<_> = (0..phrases).map(|i| format!("\"w{i} w{i}\"")).collect();
        let words = format!("'cats {}'", phrases.join(" "));
        assert_eq!(by_index(&mut c, &words), by, "{words}");
    }
    // Nor of many words, or of their number: those of a long text.
    for (words, by) in [(1024, true), (1025, false)] {
        let words: Vec<_> = (1..=words).map(|i| format!("w{i}")).collect();
        let words = format!("'w5 w5 w6 w8 {}'", words.join(" "));
        assert_eq!(by_index(&mut c, &words), by, "{}", words.len());
    }
    // Fewer rows than are wanted have a word: a scan gives the others.
    assert!(!by_index(&mut c, "'w3 w4'"));
    // Rows without a word that is asked for follow, and nulls after them.
    let all = "select id, body <@> 'w5 w6' from t where id < 9 or id >= 2000 order by body <@> 'w5 w6' limit 20";
    let rows = ask(&mut c, all).unwrap();
    assert_eq!(rows.len(), 12);
    assert!(rows[0].starts_with("5 | -") && rows[1].starts_with("6 | -"));
    assert!(rows[2..11].iter().all(|r| r.ends_with(" | 0")), "{rows:?}");
    assert_eq!(rows[11], "2000 | null");
    // A condition that wants some of the words leaves the others unread.
    let some = "select id from t where 1 / far is not null and body <@> 'w5 w6' < 0 order by body <@> 'w5 w6' limit 9";
    assert_eq!(ask(&mut c, some).unwrap(), ["5", "6"]);
    // Every number is less than `NaN`.
    let every = "select count(*) from (select id from t where body <@> 'w5 w6' < 'NaN'::float8 order by body <@> 'w5 w6' limit 9) r";
    assert_eq!(ask(&mut c, every).unwrap(), ["9"]);
    let mut other = login(&running);
    // A constraint would be over what the other rows have.
    for column in [
        "b text check (b <@> 'cat' < 0)",
        "s float8 default ('a' <@> 'b')",
    ] {
        let made = ask(&mut other, &format!("create table c ({column})"));
        assert!(made.unwrap_err().contains("0A000"), "{column}");
    }
    for of_rows in [
        "alter table t alter body type text using (body <@> 'cat')::text",
        "copy t from stdin where body <@> 'cat' < 0",
    ] {
        let refused = ask(&mut other, of_rows).unwrap_err();
        assert!(
            refused.contains("0A000") && refused.contains("<@>"),
            "{refused}"
        );
    }
    // What was written is ranked by what was there before.
    let written = "insert into t values (4000, 'w5') returning (body <@> 'w5') < -5";
    assert_eq!(
        ask(&mut other, &format!("begin; {written}")).unwrap(),
        ["t"]
    );
    // Of two texts of a row the better one stays.
    let better = "insert into t values (5, 'w5 w5'), (6, 'none') on conflict (id) do update set body = excluded.body where excluded.body <@> 'w5' < t.body <@> 'w5' returning id";
    assert_eq!(ask(&mut other, better).unwrap(), ["5"]);
    done(&mut other, "rollback");
    // What this transaction did counts, and for no other.
    done(
        &mut c,
        "delete from t where id = 5; insert into t values (3000, 'w6 w6 w6'); update t set body = 'w5' where id = 8",
    );
    assert_eq!(ask(&mut c, some).unwrap(), ["3000", "8", "6"]);
    assert_eq!(ask(&mut other, some).unwrap(), ["5", "6"]);
    done(&mut c, "commit");
    assert_eq!(ask(&mut other, some).unwrap(), ["3000", "8", "6"]);
    drop((c, other));
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// Each reads texts as it is configured, whichever is the first.
#[test]
fn of_two_indexes_the_one_that_is_named_ranks() {
    let data = directory("ranking-two");
    let running = start(&data, Some(&store(1)));
    let mut c = login(&running);
    filled(&mut c);
    done(
        &mut c,
        "create index i on t using bm25 (body) with (text_config = 'simple', k1 = 2, b = 0); create index j on t using bm25 (body) with (text_config = 'english')",
    );
    until(&mut c, "i", "ready");
    until(&mut c, "j", "ready");
    done(&mut c, "begin");
    let count = |c: &mut Client, words: &str| {
        let sql = format!(
            "select count(*), count(distinct body <@> {words}) from t where body <@> {words} < 0"
        );
        ask(c, &sql).unwrap()
    };
    for (words, found) in [
        ("'cats'", "10 | 1"),
        ("'cat'", "0 | 0"),
        ("'i:cat'::bm25query", "0 | 0"),
        ("'j:cat'::bm25query", "10 | 7"),
        ("'j:the'::bm25query", "0 | 0"),
        ("'the'", "1 | 1"),
        // Without the type it is a text, whose words these are.
        ("'j:cats'", "10 | 1"),
    ] {
        assert_eq!(count(&mut c, words), [found], "{words}");
        // With one row or none the others are to be read.
        let few = !found.starts_with("10");
        assert_eq!(by_index(&mut c, words), !few, "{words}");
    }
    // Each with a plan of its own, though they differ in a literal only, and the first names none.
    for (words, sum) in [
        ("cats", true),
        ("j:cat", true),
        ("cat", false),
        ("i:cat", false),
    ] {
        let sql = format!("select sum(body <@> '{words}'::bm25query) < 0 from t");
        assert_eq!(
            ask(&mut c, &sql).unwrap(),
            [["f", "t"][usize::from(sum)]],
            "{words}"
        );
    }
    let gone = ask(&mut c, "select body <@> 'k:cat'::bm25query from t").unwrap_err();
    assert!(gone.contains("42704"), "{gone}");
    done(&mut c, "rollback; drop index i; begin");
    assert_eq!(count(&mut c, "'cat'"), ["10 | 7"]);
    assert!(by_index(&mut c, "'cat'"));
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// AC-108: no store, an index that the transaction made or dropped, and one that its view does not know.
#[test]
fn an_index_that_does_not_serve_is_done_without() {
    const INDEX: &str = "create index i on t using bm25 (body) with (text_config = 'english')";
    let data = directory("ranking-none");
    let running = start(&data, None);
    let mut c = login(&running);
    filled(&mut c);
    done(&mut c, INDEX);
    done(&mut c, "begin");
    assert!(!by_index(&mut c, "'cat'"));
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();

    let running = start(&data, Some(&store(1)));
    let mut c = login(&running);
    filled(&mut c);
    let mut early = login(&running);
    done(&mut early, "begin isolation level repeatable read");
    assert_eq!(ask(&mut early, "select count(*) from t").unwrap(), ["1003"]);
    done(&mut c, "begin");
    done(&mut c, INDEX);
    assert!(!by_index(&mut c, "'cat'"));
    done(&mut c, "commit");
    until(&mut c, "i", "ready");
    done(&mut c, "begin");
    assert!(by_index(&mut c, "'cat'"));
    assert!(!by_index(&mut early, "'cat'"));
    done(&mut c, "drop index i");
    assert!(!by_index(&mut c, "'cat'"));
    drop((c, early));
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// AC-107: what a text gets depends on all the others, so two that rank and write have met.
#[test]
fn who_ranks_has_read_every_row() {
    let data = directory("ranking-skew");
    let running = start(&data, Some(&store(1)));
    let mut c = login(&running);
    filled(&mut c);
    done(
        &mut c,
        "create index i on t using bm25 (body) with (text_config = 'english')",
    );
    until(&mut c, "i", "ready");
    for (level, both) in [("serializable", false), ("repeatable read", true)] {
        let mut two = [login(&running), login(&running)];
        for c in &mut two {
            done(c, &format!("begin isolation level {level}"));
            assert_eq!(best(c, "'cat w3'").unwrap().len(), 3);
        }
        let mut ended = Vec::new();
        for (c, id) in two.iter_mut().zip([3001, 3002]) {
            let answer = ask(c, &format!("insert into t values ({id}, 'dog')"));
            ended.push(answer.and_then(|_| ask(c, "commit")));
        }
        assert_eq!(ended.iter().all(Result::is_ok), both, "{level}: {ended:?}");
        let failed: Vec<_> = ended.into_iter().filter_map(Result::err).collect();
        assert!(failed.iter().all(|e| e.contains("40001")), "{failed:?}");
        done(&mut c, "delete from t where id > 3000");
    }
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

const WORDS: [&str; 10] = [
    "cat", "dogs", "running", "the", "x1", "x2", "x3", "x4", "x5", "x6",
];

/// Of a few rows each of the first words, and most of the last.
fn text(r: &mut Entropy, most: u64) -> String {
    let of = |r: &mut Entropy| WORDS[r.below(10).max(r.below(10)).max(r.below(4)) as usize];
    let words: Vec<_> = (0..r.below(most)).map(|_| of(r)).collect();
    words.join(" ")
}

/// Compares what an index finds best with a sort of all rows by what the same statement gives them. Says
/// how many rows had something, and whether no others were looked at.
fn compare(c: &mut Client, open: &mut bool, r: &mut Entropy) -> (usize, bool) {
    let mut words = text(r, 4);
    if r.below(5) == 0 {
        words = format!("\"{words}\" {}", text(r, 3));
    }
    let words = ["'WORDS'", "'WORDS'", "'simple:WORDS'::bm25query"][r.below(3) as usize]
        .replace("WORDS", &words);
    if !*open && r.below(3) == 0 {
        let sql = format!(
            "select id from t where 1 / n is not null order by body <@> {words} limit {}",
            1 + r.below(5)
        );
        let answer = ask(c, &sql);
        assert!(answer.is_ok() || answer.clone().unwrap_err().contains("22012"));
        return (0, answer.is_ok());
    }
    let cond = match r.below(4) {
        0 => format!("n < {}", r.below(10)),
        1 => format!("body <@> {words} < {}", -(r.below(3) as i64)),
        _ => "true".to_string(),
    };
    let many = [1000, 20, 20, 20][r.below(4) as usize];
    let most = 1 + r.below(many);
    // Both sides of one statement have the same statistics.
    let sql = format!(
        "select a.every, b.every, a.one, a.rows from (select array_agg(s order by s) every, count(distinct id) one, count(*) rows from (select id, body <@> {words} s from t where {cond} order by body <@> {words} limit {most}) i) a, (select array_agg(s order by s) every from (select s from (select body <@> {words} s from t where {cond}) r order by s + 0 limit {most}) o) b"
    );
    match ask(c, &sql) {
        Ok(rows) => {
            let of: Vec<&str> = rows[0].split(" | ").collect();
            assert_eq!((of[0], of[2]), (of[1], of[3]), "{sql}");
            (of[0].matches('-').count(), false)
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

/// AC-106: whatever the transactions do, whatever goes to files, and whether the index serves, is built or
/// is behind.
fn random(seed: u64) {
    let data = directory(&format!("ranking-random-{seed}"));
    let store = store(seed);
    let mut running = start_with(&data, Some(&store), 1 << 20);
    let mut r = Entropy::new(seed);
    let (mut found, mut served) = (0, 0);
    let mut c: Vec<_> = (0..3).map(|_| login(&running)).collect();
    done(
        &mut c[0],
        "create table t (id int primary key, body text, n int, pad text); insert into t values (-1, 'far', 0, '')",
    );
    for at in 0..6 {
        let rows: Vec<_> = (0..150)
            .map(|i| {
                let (id, text) = (at * 150 + i, text(&mut r, 6));
                format!("({id}, '{text}', {}, '')", 1 + id % 10)
            })
            .collect();
        done(
            &mut c[0],
            &format!("insert into t values {}", rows.join(", ")),
        );
    }
    let names = ["english", "simple"];
    for name in names {
        let with = ["k1 = 1.2", "k1 = 0.5, b = 1"][usize::from(name == "simple")];
        done(
            &mut c[0],
            &format!(
                "create index {name} on t using bm25 (body) with (text_config = '{name}', {with})"
            ),
        );
    }
    let mut open = [false; 3];
    for step in 0..600 {
        let at = r.below(3) as usize;
        // Each has keys of its own, so none waits for another.
        let id = r.below(300) * 3 + at as u64;
        let sql = match r.below(16) {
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
            4 => format!("update t set body = null where id = {id}"),
            5 => format!("update t set pad = repeat('x', 3000) where id % 3 = {at} and id < {id}"),
            6 => format!(
                "update t set body = body || ' {}' where id % 3 = {at} and body <@> '{}' < -2",
                text(&mut r, 6),
                text(&mut r, 3)
            ),
            7 | 8 => format!(
                "delete from t where id = {id}; insert into t values ({id}, '{}', {}, '')",
                text(&mut r, 6),
                1 + r.below(10)
            ),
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
fn the_best_rows_are_those_of_a_sort_of_all() {
    random(1);
}

#[test]
fn they_are_so_for_other_seeds() {
    random(2);
    random(3);
}
