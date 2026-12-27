//! Random queries over tables of every kind answer the same whether parts of them run where the rows are or not.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/cluster.rs"]
mod cluster;
#[path = "support/nodes.rs"]
mod nodes;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;
#[path = "support/spread.rs"]
mod spread;

use client::Client;
use nodes::Nodes;
use pscale_sim::Entropy;
use spread::{ROWS, define, done, fill, fill_anew, groups};

fn pick<'a>(r: &mut Entropy, of: &[&'a str]) -> &'a str {
    of[r.below(of.len() as u64) as usize]
}

const TABLES: &[&str] = &["t", "t", "t", "s", "v", "r", "g", "h"];

fn condition(r: &mut Entropy, x: &str) -> String {
    let (a, id) = (r.below(211), r.below(ROWS));
    match r.below(11) {
        0 | 1 => "true".into(),
        2 => format!("{x}.a = {a}"),
        3 => format!("{x}.a between {a} and {}", a + r.below(40)),
        4 => format!("{x}.id = {id}"),
        5 => format!("{x}.id > {id} and {x}.a <> {a}"),
        6 => format!("{x}.b like 'b{}%'", r.below(4)),
        7 => format!("{x}.a in ({a}, {}, {})", r.below(211), r.below(211)),
        8 => format!("{x}.b is null"),
        9 => format!("{x}.d % 3 = 1"),
        _ => format!("{x}.c * 2 > {}.5", r.below(9)),
    }
}

fn on(r: &mut Entropy) -> &'static str {
    match r.below(6) {
        0 | 1 => "x.a = y.a and x.id = y.id",
        2 => "x.a = y.a",
        3 => "x.id = y.id",
        4 => "x.a = y.a and x.id < y.id",
        _ => "x.b = y.b and x.a = y.a",
    }
}

/// What stands between `from` and what follows `where`, over `x`, with `y` if there is a second.
fn from(r: &mut Entropy) -> (String, bool) {
    let (t, s) = (pick(r, TABLES), pick(r, TABLES));
    let on = on(r);
    let (p, q) = (condition(r, "x"), condition(r, "y"));
    match r.below(9) {
        0..=2 => (format!("{t} x where {p}"), false),
        3 => (format!("{t} x join {s} y on {on} where {p} and {q}"), true),
        4 => (
            format!("{t} x left join {s} y on {on} and {q} where {p}"),
            true,
        ),
        5 => (format!("{t} x right join {s} y on {on} where {q}"), true),
        6 => (
            format!("{t} x where {p} and exists (select from {s} y where {on} and {q})"),
            false,
        ),
        7 => (
            format!("{t} x where {p} and not exists (select from {s} y where {on} and {q})"),
            false,
        ),
        _ => (
            format!("{t} x where {p} and x.a not in (select y.a from {s} y where {q})"),
            false,
        ),
    }
}

/// A query, and whether its rows have an order.
fn query(r: &mut Entropy) -> (String, bool) {
    let (from, two) = from(r);
    let aggs = [
        "count(*)",
        "count(x.b)",
        "sum(x.a)",
        "sum(x.d)",
        "avg(x.id)",
        "avg(x.c)",
        "sum(x.c)",
        "min(x.b)",
        "max(x.c)",
        "bool_or(x.a > 100)",
        "bit_xor(x.id)",
        "count(distinct x.a)",
        "string_agg(x.b, ',' order by x.b)",
        "sum(x.id) filter (where x.a > 50)",
        "stddev(x.a)",
    ];
    let some: Vec<_> = (0..1 + r.below(3)).map(|_| pick(r, &aggs)).collect();
    let some = some.join(", ");
    let down = pick(r, &["", " desc", " desc nulls last"]);
    let limit = match r.below(3) {
        0 => format!(" limit {}", r.below(60)),
        1 => format!(" limit {} offset {}", r.below(60), r.below(40)),
        _ => String::new(),
    };
    let second = if two { ", y.id, y.b" } else { "" };
    match r.below(10) {
        0 => (format!("select x.*{second} from {from}"), false),
        1 | 2 => {
            let by = if two { ", y.a, y.id" } else { "" };
            let q = format!(
                "select x.id, x.a, x.b{second} from {from} order by x.b{down}, x.a, x.id{by}{limit}"
            );
            (q, true)
        }
        3 => (format!("select {some} from {from}"), true),
        4 => (
            format!("select x.a, {some} from {from} group by x.a order by x.a{down}{limit}"),
            true,
        ),
        5 => (
            format!("select x.b, {some} from {from} group by x.b having count(*) > 2"),
            false,
        ),
        6 => (
            format!("select distinct x.b, x.a % 5 from {from} order by 1{down}, 2{limit}"),
            true,
        ),
        7 => (
            format!(
                "select x.a, rank() over (partition by x.a order by x.b, x.id) from {from} union all select id, 0 from g"
            ),
            false,
        ),
        8 => (
            format!("with w as (select x.a, x.id from {from}) select count(*), sum(a) from w"),
            true,
        ),
        _ => (
            format!("select h.id, (select count(*) from {from}) from h where h.a < 20"),
            false,
        ),
    }
}

fn answer(c: &mut Client, sql: &str, ordered: bool) -> Vec<String> {
    let mut all = c.query(sql);
    if !ordered {
        all.sort_unstable();
    }
    all
}

/// `sql` with fragments and without; how many rows it has.
fn both(c: &mut Client, (sql, ordered): &(String, bool), seed: u64) -> usize {
    done(c, "set pscale.fragments = on");
    let sent = answer(c, sql, *ordered);
    done(c, "set pscale.fragments = off");
    let fetched = answer(c, sql, *ordered);
    let told = |a: &[String]| a.iter().take(5).cloned().collect::<Vec<_>>();
    assert!(
        sent == fetched && sent.iter().any(|l| l.starts_with("done")),
        "seed {seed}: {sql}: {} {:?} and {} {:?}",
        sent.len(),
        told(&sent),
        fetched.len(),
        told(&fetched)
    );
    sent.len() - 2
}

fn write(r: &mut Entropy) -> String {
    let t = pick(r, TABLES);
    let p = condition(r, "x");
    match r.below(4) {
        0 => format!("update {t} x set c = c + 1, b = 'new' where {p}"),
        1 => format!("delete from {t} x where {p} and x.id % 5 = 1"),
        2 => format!("update {t} x set a = a + 500 where {p} and x.id < 9000 and x.id % 3 = 1"),
        _ => format!(
            "insert into {t} select id + 9000, a, b, c, d from s x where {p} on conflict do nothing"
        ),
    }
}

/// Queries `seeds` by turns with writes, in transactions of every level, and cursors of before those writes.
fn check(nodes: &Nodes, seeds: std::ops::Range<u64>) {
    let c = &mut nodes.client_of(1, "o");
    let (mut some, mut asked) = (0, 0);
    for seed in seeds {
        let r = &mut Entropy::new(seed);
        for way in ["enable_seqscan", "enable_hashjoin", "enable_nestloop"] {
            let on = ["on", "off"][usize::from(r.below(4) == 0)];
            done(c, &format!("set {way} = {on}"));
        }
        for _ in 0..3 {
            some += usize::from(both(c, &query(r), seed) > 0);
        }
        let level = pick(r, &["read committed", "repeatable read", "serializable"]);
        done(c, &format!("begin isolation level {level}"));
        let (before, ordered) = query(r);
        for (name, on) in [("sent", "on"), ("fetched", "off")] {
            done(c, &format!("set pscale.fragments = {on}"));
            done(c, &format!("declare {name} cursor for {before}"));
        }
        for _ in 0..1 + r.below(2) {
            done(c, &write(r));
        }
        let [sent, fetched] =
            ["sent", "fetched"].map(|name| answer(c, &format!("fetch all from {name}"), ordered));
        assert!(sent == fetched, "seed {seed}: a cursor for {before}");
        for _ in 0..2 {
            some += usize::from(both(c, &query(r), seed) > 0);
        }
        let end = pick(r, &["commit", "rollback", "rollback"]);
        c.query(end);
        asked += 5;
    }
    // Most have rows, or they would tell little.
    assert!(some * 3 > asked * 2, "{some} of {asked}");
    let ran: u64 = [2, 3].iter().map(|n| nodes.up[n].0.ran().begun()).sum();
    assert!(2 * ran > asked as u64, "{ran}");
}

/// AC-115.
#[test]
fn queries_answer_the_same_wherever_their_parts_run() {
    let nodes = groups("fragments_random", |_| {});
    let c = &mut nodes.client_of(1, "o");
    define(c);
    fill(c);
    // Half of the seeds after a `TRUNCATE`, as the nodes tell each other where things lie.
    let seeds = std::env::var("PSCALE_SEEDS").map_or(60, |n| n.parse().unwrap());
    check(&nodes, 0..seeds / 2);
    fill_anew(c);
    check(&nodes, seeds / 2..seeds);
}

/// AC-121: one node runs none, and its rows are fetched.
#[test]
fn a_node_that_runs_none_changes_no_answer() {
    let nodes = groups("fragments_old", |n| n.old = vec![3]);
    let c = &mut nodes.client_of(1, "o");
    define(c);
    fill(c);
    check(&nodes, 1000..1010);
    assert_eq!(nodes.up[&3].0.ran().begun(), 0);
}
