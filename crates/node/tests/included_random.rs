//! Searches with conditions on the columns that their index includes: whatever transactions do, they find what a
//! scan finds.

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
use searching::{ask, done, login, start_with, stop, until};

/// The columns included, with values of each, those at its ends among them. Any may be null.
const COLUMNS: [(&str, &str, &[&str]); 19] = [
    (
        "n",
        "int",
        &["'-2147483648'", "'-1'", "0", "1", "2", "2147483647"],
    ),
    ("s", "int2", &["'-32768'", "'0'", "'5'", "'32767'"]),
    (
        "b",
        "int8",
        &[
            "'-9223372036854775808'",
            "'-7'",
            "'0'",
            "'9223372036854775807'",
        ],
    ),
    (
        "day",
        "date",
        &["'-infinity'", "'1999-12-31'", "'2026-01-01'", "'infinity'"],
    ),
    (
        "at",
        "timestamp",
        &["'-infinity'", "'2026-01-01 10:00:00.000001'", "'infinity'"],
    ),
    (
        "zoned",
        "timestamptz",
        &["'2026-01-01 10:00+00'", "'2026-01-01 10:00+02'"],
    ),
    ("flag", "bool", &["true", "false"]),
    (
        "x",
        "float8",
        &[
            "'-Infinity'",
            "'-1.5'",
            "'-0'",
            "'0'",
            "'1e-320'",
            "'Infinity'",
            "'NaN'",
        ],
    ),
    (
        "y",
        "float4",
        &[
            "'-Infinity'",
            "'-1.5'",
            "'-0'",
            "'0'",
            "'1e-44'",
            "'Infinity'",
            "'NaN'",
        ],
    ),
    ("tag", "text", &["''", "'a'", "'b'", "'a '", LONG]),
    ("code", "varchar(9)", &["''", "'k-1'", "'k-2'"]),
    (
        "u",
        "uuid",
        &[
            "'00000000-0000-0000-0000-000000000000'",
            "'ffffffff-ffff-ffff-ffff-ffffffffffff'",
        ],
    ),
    // An index is asked no conditions on these.
    ("price", "numeric", &["'NaN'", "'-1.50'", "'1e30'"]),
    ("doc", "jsonb", &["'{\"a\": [1, null]}'", "'[]'"]),
    ("c", "char(3)", &["''", "'x'", "'xyz'"]),
    ("took", "interval", &["'1 mon -2 days'", "'0'"]),
    ("raw", "bytea", &["''", "'\\x00ff00'"]),
    ("many", "int[]", &["'{}'", "'{1,null}'"]),
    ("later", "timetz", &["'10:00+02'", "'24:00-15'"]),
];
/// How many of them it is asked about.
const TOLD: u64 = 12;

/// More than an index keeps: only the row tells.
const LONG: &str = "repeat('long ', 300)";

fn pick<'a>(r: &mut Entropy, of: &[&'a str]) -> &'a str {
    of[r.below(of.len() as u64) as usize]
}

/// The values of a row, from its id on.
fn row(r: &mut Entropy, id: u64) -> String {
    let words = ["cat", "dog", "bird", "", "cat dog", "dog dog cat"];
    let text = pick(r, &words);
    let place = format!("'[{},{}]'", r.below(20), r.below(20));
    let mut all = vec![
        id.to_string(),
        "1".to_string(),
        format!("'{text}'"),
        format!("'{text}'"),
        if r.below(9) == 0 {
            "null".into()
        } else {
            place
        },
    ];
    for (_, _, values) in COLUMNS {
        let value = match r.below(6) {
            0 => "null",
            // Few, or some search would read rows for it every time.
            _ => match pick(r, values) {
                LONG if r.below(8) > 0 => "'b'",
                value => value,
            },
        };
        all.push(value.to_string());
    }
    format!("({})", all.join(", "))
}

/// What is made of the rows that a search by words finds (AC-122).
const MADE: [(&str, &str); 13] = [
    ("id", "order by id"),
    ("id, body, n", "order by id"),
    ("count(*)", ""),
    ("count(*), count(s), sum(s), min(n), max(tag)", ""),
    ("ALL", "order by id"),
    ("n, tag, flag", "order by n, tag, flag"),
    ("s, count(*), sum(n::int8)", "group by s order by s"),
    (
        "tag, flag, count(*)",
        "group by tag, flag order by tag, flag",
    ),
    ("tag, id", "order by tag desc, id limit 7"),
    ("distinct flag, s", "order by flag, s"),
    ("max(id)", "having count(*) > 3"),
    (
        "id, (select count(*) from t u where u.id = t.n)",
        "order by id",
    ),
    ("1", "limit 3"),
];

fn condition(r: &mut Entropy) -> String {
    let (name, ty, values) = COLUMNS[r.below(TOLD) as usize];
    let value = |r: &mut Entropy| format!("{}::{ty}", pick(r, values));
    match r.below(12) {
        0 => format!("{name} is null"),
        1 => format!("{name} is not null"),
        2 => format!("{name} between {} and {}", value(r), value(r)),
        3 => format!("{name} in ({}, {}, null)", value(r), value(r)),
        4 => format!("{name} = any (array[{}, {}])", value(r), value(r)),
        5 => format!("({name} = {} or {name} = {})", value(r), value(r)),
        6 if name == "flag" => "flag".into(),
        7 if name == "flag" => "not flag".into(),
        6 => format!("{} >= {name}", value(r)),
        // No index tells of these.
        7 => format!("{name} <> {}", value(r)),
        8 => format!("{name} = (select {})", value(r)),
        n => format!("{name} {} {}", ["=", "<", ">"][n as usize - 9], value(r)),
    }
}

/// What the rows of one search are, by an index and by a scan.
fn compare(c: &mut Client, r: &mut Entropy) -> Result<usize, String> {
    let conditions: Vec<_> = (0..1 + r.below(3)).map(|_| condition(r)).collect();
    let conditions = conditions.join(" and ");
    let word = pick(r, &["cat", "dog", "bird", "dog | bird", "!cat & dog"]);
    let k = 1 + r.below(12);
    let place = format!("'[{},{}]'", r.below(20), r.below(20));
    let asked = match r.below(3) {
        0 => {
            // Some read rows, and most only what the index has.
            let (what, tail) = MADE[r.below(MADE.len() as u64) as usize];
            let short = |(name, ..): &(&'static str, _, _)| (*name != "tag").then_some(*name);
            let all: Vec<_> = COLUMNS.iter().filter_map(short).collect();
            let what = what.replace("ALL", &all.join(", "));
            let sql = format!("select {what} from t where w @@ '{word}' and {conditions} {tail}");
            [sql.clone(), sql]
        }
        // Both sides of one statement have the same statistics. Rows of equal rank come in any order, so only the
        // ranks are told.
        1 => {
            let by = "body <@> to_bm25query('cat dog', 'ranks')";
            let ranks = |order: &str| {
                format!(
                    "select array_agg(s order by s) from (select {by} s from t where {conditions} order by {order} limit {k}) r"
                )
            };
            let sql = format!(
                "select ({}), ({})",
                ranks(by),
                ranks(&format!("({by}) + 0"))
            );
            let rows = ask(c, &sql)?;
            let (by_index, by_sort) = rows[0].split_once(" | ").unwrap();
            assert_eq!(by_index, by_sort, "{sql}");
            return Ok(by_sort.matches('-').count());
        }
        _ => {
            let of = |key: &str| {
                let near = format!("v <-> {place}");
                format!(
                    "select {near} from t where {conditions} order by {} limit {k}",
                    key.replace('?', &near)
                )
            };
            [of("?"), of("(?) + 0")]
        }
    };
    let mut by_index = ask(c, &asked[0])?;
    done(c, "set enable_indexscan = off");
    let by_scan = ask(c, &asked[1])?;
    done(c, "set enable_indexscan = on");
    if by_index != by_scan && asked[0].contains("<->") {
        // The index gives all of so few rows once it knows a condition. Else it looks for the nearest in a few clusters,
        // and one may lie in another: then the next are given, as many. A search that looks closely at more rows than
        // there are misses none of them.
        let plan = ask(c, &format!("explain {}", asked[0]))?.join("\n");
        assert!(
            !plan.contains("Index Cond"),
            "{}: {by_index:?}, not {by_scan:?}",
            asked[0]
        );
        let far = |rows: &[String]| -> Vec<f64> {
            rows.iter()
                .map(|d| d.parse().unwrap_or(f64::INFINITY))
                .collect()
        };
        let (found, nearest) = (far(&by_index), far(&by_scan));
        assert_eq!(found.len(), nearest.len(), "{}", asked[0]);
        assert!(found.is_sorted(), "{}: {found:?}", asked[0]);
        assert!(
            found.iter().zip(&nearest).all(|(f, n)| f >= n),
            "{}",
            asked[0]
        );
        done(c, "set hnsw.ef_search = 1000");
        by_index = ask(c, &asked[0])?;
        done(c, "reset hnsw.ef_search");
    }
    assert_eq!(by_index, by_scan, "{}", asked[0]);
    Ok(by_scan.len())
}

/// AC-121.
fn random(seed: u64) {
    let data = directory(&format!("included-random-{seed}"));
    let store = MemStore::new(Arc::new(TokioTimer::new()), seed);
    let mut running = start_with(&data, Some(&store), 1 << 20);
    let mut r = Entropy::new(seed);
    let mut c: Vec<_> = (0..3).map(|_| login(&running)).collect();
    let columns: Vec<_> = COLUMNS
        .iter()
        .map(|(n, ty, _)| format!("{n} {ty}"))
        .collect();
    let names: Vec<_> = COLUMNS.iter().map(|(n, ..)| *n).collect();
    done(
        &mut c[0],
        &format!(
            "create table t (id int primary key, far int, body text, w tsvector, v vector(2), {})",
            columns.join(", ")
        ),
    );
    for at in 0..5 {
        let rows: Vec<_> = (0..120).map(|i| row(&mut r, at * 120 + i)).collect();
        done(
            &mut c[0],
            &format!("insert into t values {}", rows.join(", ")),
        );
    }
    let names = names.join(", ");
    for index in [
        format!("words on t using gin (w) include ({names})"),
        format!("ranks on t using bm25 (body) include ({names}) with (text_config = simple)"),
        format!("places on t using hnsw (v vector_l2_ops) include ({names})"),
    ] {
        done(&mut c[0], &format!("create index {index}"));
    }
    let mut open = [false; 3];
    let mut found = 0;
    for step in 0..700 {
        let at = r.below(3) as usize;
        // Each has keys of its own, so none waits for another.
        let id = r.below(200) * 3 + at as u64;
        let sql = match r.below(16) {
            0 if !open[at] => {
                open[at] = true;
                let levels = ["read committed", "repeatable read", "serializable"];
                format!("begin isolation level {}", pick(&mut r, &levels))
            }
            1 if open[at] => "savepoint s".to_string(),
            2 if open[at] => "rollback to s".to_string(),
            0..=2 => {
                open[at] = false;
                pick(&mut r, &["commit", "commit", "rollback"]).to_string()
            }
            3 => format!("delete from t where id = {id}"),
            // A column alone, of many rows.
            4 | 5 => {
                let (name, _, values) = COLUMNS[r.below(COLUMNS.len() as u64) as usize];
                let value = pick(&mut r, values);
                format!(
                    "update t set {name} = {value} where id % 3 = {at} and id < {id} and {}",
                    condition(&mut r)
                )
            }
            6 | 7 => {
                let row = row(&mut r, id);
                format!("delete from t where id = {id}; insert into t values {row}")
            }
            _ => match compare(&mut c[at], &mut r) {
                Ok(rows) => {
                    found += rows;
                    continue;
                }
                // It may learn when it reads that it cannot be serialized.
                Err(e) => {
                    assert!(open[at] && e.contains("40001"), "{e}");
                    done(&mut c[at], "rollback; set enable_indexscan = on");
                    open[at] = false;
                    continue;
                }
            },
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
            for name in ["words", "ranks", "places"] {
                until(&mut c[0], name, "ready");
            }
        }
        if step % 230 == 229 {
            c.clear();
            stop(running);
            running = start_with(&data, Some(&store), 1 << 20);
            c = (0..3).map(|_| login(&running)).collect();
            open = [false; 3];
        }
    }
    drop(c);
    stop(running);
    assert!(found > 300, "{found}");
    std::fs::remove_dir_all(&data).unwrap();
}

#[test]
fn conditions_in_the_index_hold_for_the_rows_that_a_scan_finds() {
    random(1);
}

#[test]
fn they_do_so_for_other_seeds() {
    random(2);
    random(3);
}
