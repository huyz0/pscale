//! Texts ranked by bm25 for the words of another table's rows, each its own.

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

/// The best texts for each row of another table are those for its words alone, and the index gives them.
#[test]
fn each_row_of_another_table_has_its_best_texts() {
    let data = directory("ranking-each");
    let running = start(&data, Some(&store(4)));
    let mut c = login(&running);
    filled(&mut c);
    done(
        &mut c,
        "create index i on t using bm25 (body) with (text_config = 'english')",
    );
    until(&mut c, "i", "ready");
    done(
        &mut c,
        "create table q (n int primary key, words text); insert into q values (1, 'cat pad'), (2, 'pad w20'), (3, null), (4, 'nope'), (5, 'cat pad'), (6, 'w7 cats')",
    );
    let alone = |c: &mut Client, words: &str| {
        let sql = format!(
            "select id, round((body <@> {words})::numeric, 6) from t order by body <@> {words}, id limit 3"
        );
        ask(c, &sql).unwrap()
    };
    let mut wanted = Vec::new();
    for (n, words) in [
        (1, "'cat pad'"),
        (2, "'pad w20'"),
        (5, "'cat pad'"),
        (6, "'w7 cats'"),
    ] {
        let rows = alone(&mut c, words);
        wanted.extend(rows.iter().map(|r| format!("{n} | {r}")));
    }
    // Only a scan divides by zero; the rows that rank alike are told apart above the search.
    let each = |c: &mut Client, limit: u32| {
        let sql = format!(
            "select n, r.id, round(r.s::numeric, 6) from q, lateral (select id, s from (select id, body <@> q.words s from t where 1 / far is not null order by body <@> q.words limit {limit}) b order by s, id limit 3) r where n in (1, 2, 5, 6) order by n, s, r.id"
        );
        ask(c, &sql)
    };
    assert_eq!(each(&mut c, 9).unwrap(), wanted);
    // Words of which no text has any, and none at all, are asked for by the same search between others.
    let every = [
        "'cat pad'",
        "'pad w20'",
        "null",
        "'nope'",
        "'cat pad'",
        "'w7 cats'",
    ];
    let best = "select (select round((body <@> q.words)::numeric, 6) from t order by body <@> q.words limit 1) from q order by n";
    let best = ask(&mut c, best).unwrap();
    for (score, words) in best.iter().zip(every) {
        let sql = format!(
            "select round((body <@> {words})::numeric, 6) from t order by body <@> {words} limit 1"
        );
        assert_eq!(
            ask(&mut c, &sql).unwrap(),
            std::slice::from_ref(score),
            "{words}"
        );
    }
    let five = "select n, count(r.s), count(*), min(r.s) = max(r.s) from q, lateral (select body <@> q.words s from t order by s limit 5) r where n in (3, 4) group by n order by n";
    assert_eq!(
        ask(&mut c, five).unwrap(),
        ["3 | 0 | 5 | null", "4 | 5 | 5 | t"]
    );
    // One text a row, with the statistics of that row's words.
    let one = "select n, round((body <@> words)::numeric, 6) from q join t on t.id = 7 order by n";
    let one = ask(&mut c, one).unwrap();
    let of = |c: &mut Client, words: &str| {
        let sql = format!("select round((body <@> {words})::numeric, 6) from t where id = 7");
        ask(c, &sql).unwrap().remove(0)
    };
    for (row, words) in one.iter().zip(every) {
        let right = of(&mut c, words);
        assert_eq!(row.split_once(" | ").unwrap().1, right, "{words}");
    }
    // Without the index they are the same.
    done(&mut c, "drop index i; update t set far = 1 where id = 0");
    assert_eq!(each(&mut c, 9).unwrap(), wanted);
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}

/// The best texts can be locked as they are found: those that another transaction has are waited for and looked at
/// again as they are by then, or passed over for the next best. An index changes nothing: all rows are sorted.
#[test]
fn the_best_texts_are_locked() {
    let data = directory("ranking-locks");
    let running = start(&data, Some(&store(5)));
    let mut c = login(&running);
    filled(&mut c);
    let mut other = login(&running);
    let best = |c: &mut Client, how: &str| {
        let sql =
            format!("select id, body from t order by body <@> 'cats' limit 3 for update {how}");
        ask(c, &sql)
    };
    let index = "create index i on t using bm25 (body) with (text_config = 'english')";
    for step in ["update t set far = 1 where false", index] {
        done(&mut c, step);
        if step == index {
            until(&mut c, "i", "ready");
        }
        let all = best(&mut c, "").unwrap();
        assert_eq!(
            all,
            ["7 | w7 cats", "707 | w707 cats", "407 | w407 cats pad"],
            "{step}"
        );
        done(
            &mut other,
            "begin; update t set body = 'w707 dogs' where id = 707",
        );
        let next = best(&mut c, "skip locked").unwrap();
        assert_eq!(next[0], "7 | w7 cats");
        assert_eq!(next.len(), 3, "{next:?}");
        assert!(
            next[1..]
                .iter()
                .all(|r| r.contains("cats") && !r.contains("707")),
            "{next:?}"
        );
        assert!(best(&mut c, "nowait").unwrap_err().contains("55P03"));
        // It waits, and gives the row as it is then.
        let sql = "select id, body from t order by body <@> 'cats' limit 3 for update";
        c.send(b'Q', &[sql.as_bytes(), &[0]].concat());
        assert!(!c.answers(Duration::from_millis(200)));
        done(&mut other, "commit");
        let rows = c.until_ready();
        assert!(
            rows.contains(&"row 707 | w707 dogs".to_string()),
            "{rows:?}"
        );
        done(&mut c, "update t set body = 'w707 cats' where id = 707");
    }
    drop((c, other));
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}
