//! Index ranges whose rows lie side by side in their table, or do not (AC-290): the rows and their
//! order are those of a table without the index.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use std::ops::Bound;

use client::Client;
use pscale_gateway::Settings;
use pscale_sim::Entropy;
use pscale_store::{Chunk, Store};
use pscale_txn::Isolation;
use server::Running;

const ROWS: u64 = 30_000;

fn login(s: &Running) -> Client {
    Client::login(&s.addr, &[("database", "o")]).unwrap()
}

fn rows(c: &mut Client, sql: &str) -> Vec<String> {
    let a = c.query(sql);
    assert!(a.iter().any(|l| l.starts_with("done")), "{sql}: {a:?}");
    a.into_iter().filter(|l| l.starts_with("row")).collect()
}

/// `t` with indexes and `u` without. By `near` the rows lie side by side, by `down` in stretches that
/// come from the last to the first, by `gaps` with two others between any two, by `most` with every
/// fourth one missing, and by `far` all over the table.
fn fill(c: &mut Client) {
    for t in ["t", "u"] {
        let columns =
            "id int primary key, near int, down int, gaps int, most int, far int, pad text";
        rows(c, &format!("create table {t} ({columns})"));
        for part in 0..ROWS / 2_000 {
            let (from, to) = (part * 2_000, (part + 1) * 2_000 - 1);
            let values = "i, i / 3000, 99 - i / 700, i % 3 * 10 + i / 9000, i % 4 / 3 * 10 + i / 9000, i * 7919 % 10, \
                          repeat('p', i % 90)";
            let of = format!("generate_series({from}, {to}) i");
            rows(c, &format!("insert into {t} select {values} from {of}"));
        }
    }
    for column in ["near", "down", "gaps", "most", "far"] {
        rows(c, &format!("create index t_{column} on t ({column})"));
    }
}

/// The same rows of both tables in the same order, for random ranges of each index.
fn same(c: &mut Client, seeds: std::ops::Range<u64>) {
    for seed in seeds {
        let r = &mut Entropy::new(seed);
        for (column, most) in [
            ("near", 10),
            ("down", 100),
            ("gaps", 24),
            ("most", 14),
            ("far", 10),
        ] {
            let (from, more) = (r.below(most), r.below(1 + most / 4));
            let mut rest = format!("where {column} between {from} and {}", from + more);
            if r.below(3) == 0 {
                rest += &format!(" and id % 5 <> {}", r.below(5));
            }
            let back = if r.below(2) == 0 { "" } else { " desc" };
            rest += &format!(" order by {column}{back}, id{back}");
            if r.below(3) == 0 {
                rest += &format!(" limit {}", 1 + r.below(3_000));
            }
            let mut of = |t: &str| rows(c, &format!("select id, {column}, pad from {t} {rest}"));
            let (all, some) = (of("u"), of("t"));
            assert!(
                all == some,
                "{seed} {rest}: {} of {}",
                some.len(),
                all.len()
            );
        }
    }
}

/// That ranges give their rows in the order of the index, which nothing sorts.
fn in_order(c: &mut Client) {
    for range in [
        "near between 2 and 6",
        "down between 90 and 97",
        "gaps between 11 and 12",
        "most between 1 and 2",
    ] {
        let column = range.split(' ').next().unwrap();
        let sql = format!("select id, pad from t where {range}");
        let mut all = rows(c, &format!("{sql} order by {column}, id"));
        assert!(all.len() > 900 && rows(c, &sql) == all, "{range}");
        // Read from the end, as many are equal in what they are sorted by.
        all.reverse();
        let back = rows(c, &format!("{sql} order by {column} desc"));
        assert!(back == all, "{range}, backwards");
    }
}

fn check(s: &Running) {
    let mut c = login(s);
    // Scans of an index, however many rows it finds.
    rows(&mut c, "set enable_seqscan = off");
    fill(&mut c);
    same(&mut c, 0..12);
    in_order(&mut c);
    let mut old = login(s);
    rows(&mut old, "set enable_seqscan = off");
    rows(&mut old, "begin isolation level repeatable read");
    let was = "select count(*), sum(id), sum(length(pad)) from t where near between 2 and 7";
    let before = rows(&mut old, was);
    let change = |c: &mut Client| {
        for t in ["t", "u"] {
            rows(
                c,
                &format!("delete from {t} where id % 11 = 3 or id between 7000 and 7900"),
            );
            rows(
                c,
                &format!("update {t} set pad = 'new', near = near + 1 where id % 13 = 5"),
            );
            let more = "select i, 4, 50, 11, 2, 3, 'more' from generate_series(30000, 31000) i";
            rows(c, &format!("insert into {t} {more}"));
        }
    };
    rows(&mut c, "begin");
    change(&mut c);
    same(&mut c, 12..24);
    rows(&mut c, "rollback");
    same(&mut c, 24..28);
    change(&mut c);
    same(&mut c, 28..40);
    in_order(&mut c);
    assert_eq!(rows(&mut old, was), before);
    rows(&mut old, "rollback");
    rows(&mut c, "begin isolation level serializable");
    same(&mut c, 40..44);
    rows(&mut c, "commit");
}

/// Reads a range a few rows at a time, with changes between.
fn in_parts(s: &Running, back: &str) {
    let mut c = login(s);
    rows(&mut c, "set enable_seqscan = off");
    fill(&mut c);
    let sql =
        format!("select id, pad from t where near between 1 and 4 order by near{back}, id{back}");
    let all = rows(&mut c, &sql);
    assert_eq!(all.len(), 12_000);
    c.query("begin");
    c.send(b'P', format!("\0{sql}\0\0\0").as_bytes());
    c.send(b'B', b"p\0\0\0\0\0\0\0\0");
    let (mut found, mut n) = (Vec::new(), 1_u32);
    let mut d = login(s);
    while found.len() < all.len() {
        c.send(b'E', &[b"p\0", &n.to_be_bytes()[..]].concat());
        c.send(b'S', &[]);
        found.extend(c.until_ready().into_iter().filter(|l| l.starts_with("row")));
        rows(
            &mut d,
            &format!("delete from t where id = {}", 3_000 + 2 * found.len()),
        );
        n = n * 3 + 1;
    }
    assert!(found == all);
}

/// Takes the rows that hold `text` out of the store, but not their index entries.
fn lose(store: &Store, text: &str) -> usize {
    server::common::run(async {
        let t = server::common::begin(store, Isolation::ReadCommitted);
        let (view, mut chunk, mut lost) = (t.view().unwrap(), Chunk::new(), 0);
        loop {
            let all = t.scan(view, Bound::Unbounded, Bound::Unbounded, &mut chunk);
            all.await.unwrap();
            for (key, value) in (0..chunk.len()).map(|i| chunk.row(i)) {
                if value.windows(text.len()).any(|w| w == text.as_bytes()) {
                    t.write(key, None).unwrap();
                    lost += 1;
                }
            }
            if !chunk.more() {
                break;
            }
        }
        t.commit().await.unwrap();
        lost
    })
}

#[test]
fn an_entry_without_its_row_is_an_error() {
    let store = server::common::open(&server::common::Disk::default());
    let s = server::start_on(store.clone(), Settings::default());
    let mut c = login(&s);
    rows(&mut c, "set enable_seqscan = off");
    fill(&mut c);
    // Of stretches: one found alone, one lent with others, and the last. Then one that is looked up.
    for (id, range) in [
        (3_700, "near between 1 and 1"),
        (8_400, "near between 2 and 2"),
        (11_999, "near between 3 and 3"),
        (17, "far between 3 and 3"),
    ] {
        let sql = format!("select id, pad from t where {range}");
        assert_eq!(rows(&mut c, &sql).len(), 3_000, "{range}");
        rows(
            &mut c,
            &format!("update t set pad = 'to be lost' where id = {id}"),
        );
        assert_eq!(lose(&store, "to be lost"), 1);
        let column = range.split(' ').next().unwrap();
        for sql in [&sql, &format!("{sql} order by {column} desc")] {
            let said = c.query(sql);
            let last = said.last();
            assert!(said.iter().any(|l| l.contains("XX001")), "{sql}: {last:?}");
        }
    }
}

#[test]
fn rows_side_by_side_are_those_of_the_table() {
    let s = server::start(Settings::default());
    check(&s);
}

#[test]
fn so_are_those_in_files() {
    let mut store = pscale_store::Settings::default();
    store.txn.fold_bytes = 256 << 10;
    check(&server::start_on(
        server::over_files(store),
        Settings::default(),
    ));
}

#[test]
fn a_portal_goes_on_in_the_middle_of_a_stretch() {
    in_parts(&server::start(Settings::default()), "");
    in_parts(&server::start(Settings::default()), " desc");
}
