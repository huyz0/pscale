//! Rows read from the last to the first are those read the other way, reversed: over random ranges,
//! rows of any size, deletes, a transaction's own writes and rows in files.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use client::Client;
use pscale_gateway::Settings;
use pscale_sim::Entropy;
use server::Running;

fn login(s: &Running) -> Client {
    Client::login(&s.addr, &[("database", "o")]).unwrap()
}

fn done(c: &mut Client, sql: &str) {
    let a = c.query(sql);
    assert!(a.iter().any(|l| l.starts_with("done")), "{sql}: {a:?}");
}

fn rows(c: &mut Client, sql: &str) -> Vec<String> {
    let a = c.query(sql);
    assert!(a.iter().any(|l| l.starts_with("done")), "{sql}: {a:?}");
    a.into_iter().filter(|l| l.starts_with("row")).collect()
}

/// A few rows of random keys, some with values that take many chunks.
fn write(c: &mut Client, r: &mut Entropy, large: bool) {
    let n = 1 + r.below(400);
    let of = |r: &mut Entropy| {
        let size = match r.below(20) {
            0 if large => 30_000,
            _ => r.below(60),
        };
        let a = match r.below(8) {
            0 => "null".to_owned(),
            _ => r.below(50).to_string(),
        };
        format!("({}, {a}, repeat('x', {size}))", r.below(6_000))
    };
    let mut all: Vec<_> = (0..n).map(|_| of(r)).collect();
    all.sort_unstable();
    all.dedup_by(|a, b| a.split(',').next() == b.split(',').next());
    let ids: Vec<_> = all.iter().map(|v| &v[1..v.find(',').unwrap()]).collect();
    done(c, &format!("delete from t where id in ({})", ids.join(",")));
    done(c, &format!("insert into t values {}", all.join(",")));
    if r.below(3) == 0 {
        let from = r.below(6_000);
        let to = from + r.below(1_500);
        done(
            c,
            &format!("delete from t where id between {from} and {to}"),
        );
    }
}

fn compare(c: &mut Client, r: &mut Entropy, seed: u64) {
    let from = r.below(6_000);
    let to = from + r.below(4_000);
    let a = r.below(50);
    let filter = [
        String::new(),
        format!("where id > {from}"),
        format!("where id >= {from} and id < {to}"),
        format!("where a = {a}"),
        format!("where a > {a} and a <= {}", a + r.below(20)),
        "where a is not null".to_owned(),
        format!("where a in ({a}, {}, {})", r.below(50), r.below(50)),
        format!("where id in ({from}, {to}, {})", r.below(6_000)),
    ];
    let filter = &filter[r.below(8) as usize];
    // The sorts' own order: an expression is no index's.
    let (order, sorted) = [
        ("id desc", "0 - id"),
        ("a desc, id desc", "0 - a nulls first, 0 - id"),
    ][r.below(2) as usize];
    let all = rows(
        c,
        &format!("select id, a, length(c) from t {filter} order by {sorted}"),
    );
    let got = rows(
        c,
        &format!("select id, a, length(c) from t {filter} order by {order}"),
    );
    assert_eq!(got, all, "seed {seed}: {filter} by {order}");
    let limit = [1, 3, 40, 1_500][r.below(4) as usize];
    let some = &format!("select id, a, length(c) from t {filter} order by {order} limit {limit}");
    let want = &all[..all.len().min(limit)];
    assert_eq!(rows(c, some), want, "seed {seed}: {some}");
}

fn check(s: &Running, seeds: std::ops::Range<u64>) {
    let mut c = login(s);
    done(&mut c, "create table t (id int primary key, a int, c text)");
    done(&mut c, "create index t_a on t (a)");
    for seed in seeds {
        let mut r = Entropy::new(seed);
        let own = r.below(3);
        write(&mut c, &mut r, true);
        if own > 0 {
            let level = ["repeatable read", "serializable"][own as usize - 1];
            done(&mut c, &format!("begin isolation level {level}"));
            write(&mut c, &mut r, false);
        }
        for _ in 0..4 {
            compare(&mut c, &mut r, seed);
        }
        if own > 0 {
            done(
                &mut c,
                if r.below(2) == 0 {
                    "commit"
                } else {
                    "rollback"
                },
            );
        }
    }
}

#[test]
fn rows_from_the_last_on_are_those_from_the_first_on_reversed() {
    let s = server::start(Settings::default());
    check(&s, 0..60);
}

#[test]
fn rows_of_files_are_read_from_the_last_on_too() {
    let mut store = pscale_store::Settings::default();
    store.txn.fold_bytes = 16 << 10;
    let s = server::start_on(server::over_files(store), Settings::default());
    check(&s, 100..150);
}
