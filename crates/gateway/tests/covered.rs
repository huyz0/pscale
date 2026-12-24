//! Queries that an index answers alone (AC-301, AC-302, AC-304): the rows and their order are those of
//! a table without the index, and no row is looked up.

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

const ROWS: u64 = 20_000;

fn login(s: &Running) -> Client {
    Client::login(&s.addr, &[("database", "o")]).unwrap()
}

fn rows(c: &mut Client, sql: &str) -> Vec<String> {
    let a = c.query(sql);
    assert!(a.iter().any(|l| l.starts_with("done")), "{sql}: {a:?}");
    a.into_iter().filter(|l| l.starts_with("row")).collect()
}

/// `t` with indexes and `u` without, their key in the middle of the columns. `n` and `f` cannot be read
/// from an index: some of their values are equal and differ.
fn fill(c: &mut Client) {
    for t in ["t", "u"] {
        let columns = "a int, s text, id int, b int, w timestamp, n numeric, f float8, pad text, \
                       k text, primary key (k, id)";
        rows(c, &format!("create table {t} ({columns})"));
        for part in 0..ROWS / 2_000 {
            let (from, to) = (part * 2_000, (part + 1) * 2_000 - 1);
            let values = "i * 7919 % 50, nullif('s' || i * 31 % 40, 's7'), i, nullif(i % 90, 5), \
                          timestamp '2026-01-01' + i % 70 * interval '1 hour', \
                          case i % 2 when 0 then 1.0 else 1.00 end, case i % 2 when 0 then 0 else '-0'::float8 end, \
                          repeat('p', i % 60), 'k' || i % 3";
            let of = format!("generate_series({from}, {to}) i");
            rows(c, &format!("insert into {t} select {values} from {of}"));
        }
    }
    for columns in ["a", "s, b", "b, s", "w", "n, a", "f"] {
        rows(c, &format!("create index on t ({columns})"));
    }
    rows(c, "create unique index on t (b, id)");
    rows(c, "create table few (x int, y int)");
    rows(
        c,
        "insert into few select i % 40, i from generate_series(1, 9) i",
    );
}

/// A condition of an index, and the columns that the index holds.
fn random(r: &mut Entropy) -> (String, &'static [&'static str]) {
    let (n, m) = (r.below(50), r.below(50));
    let of: [(String, &[&str]); 9] = [
        (format!("a = {n}"), &["a", "id", "k"]),
        (format!("a in ({n}, {m}, 3)"), &["a", "id", "k"]),
        (
            format!("a between {n} and {m} and id % 7 <> 2"),
            &["a", "id", "k"],
        ),
        (format!("s = 's{n}'"), &["s", "b", "id", "k"]),
        (format!("s >= 's{n}' and k <> 'k1'"), &["b", "s", "k"]),
        (format!("b = {n} and s is null"), &["s", "b", "id"]),
        (format!("b > {m}"), &["b", "s", "id"]),
        (
            format!("w < timestamp '2026-01-01' + {n} * interval '1 hour'"),
            &["w", "k", "id"],
        ),
        (
            format!("a in (select x from few where y < {n})"),
            &["a", "k", "id"],
        ),
    ];
    of[r.below(9) as usize].clone()
}

/// The same answers of both tables to random queries.
fn same(c: &mut Client, seeds: std::ops::Range<u64>) {
    for seed in seeds {
        let r = &mut Entropy::new(seed);
        let (filter, held) = random(r);
        let mut some: Vec<&str> = (held.iter().copied()).filter(|_| r.below(2) == 0).collect();
        let what = match r.below(4) {
            0 => "count(*)".to_owned(),
            1 => format!("count(*), min({}), max(id)", held[0]),
            _ => {
                some.push("id");
                some.join(", ")
            }
        };
        let mut rest = format!("where {filter}");
        if !what.starts_with("count") {
            let back = ["", " desc"][r.below(2) as usize];
            rest += &format!(" order by {}{back}, id{back}", held[0]);
            if r.below(3) == 0 {
                rest += &format!(" limit {}", 1 + r.below(900));
            }
        }
        let mut of = |t: &str| rows(c, &format!("select {what} from {t} {rest}"));
        let (all, some) = (of("u"), of("t"));
        assert!(all == some, "{seed} {what} {rest}: {all:.0?} {some:.0?}");
        let join =
            |t: &str| format!("select count(*), sum(y) from few join {t} on {t}.a = x where y < 6");
        assert_eq!(rows(c, &join("u")), rows(c, &join("t")), "{seed}");
    }
    // Equal and not the same: the rows tell which.
    for (column, value) in [("n", "1"), ("f", "0")] {
        let of = |t: &str| {
            let list = format!("string_agg({column}::text, '' order by id)");
            format!("select md5({list}), count(*) from {t} where {column} = {value}")
        };
        assert_eq!(rows(c, &of("u")), rows(c, &of("t")), "{column}");
    }
}

fn check(s: &Running) {
    let mut c = login(s);
    rows(&mut c, "set enable_seqscan = off");
    fill(&mut c);
    same(&mut c, 0..40);
    let mut old = login(s);
    rows(&mut old, "begin isolation level repeatable read");
    let was = "select count(*), sum(id), min(a) from t where a between 2 and 9";
    let before = rows(&mut old, was);
    let change = |c: &mut Client| {
        for t in ["t", "u"] {
            for sql in [
                format!("delete from {t} where id % 11 = 3 or id between 7000 and 7900"),
                format!("update {t} set a = a + 1, s = null where id % 13 = 5"),
                format!("update {t} set pad = 'new' where id % 17 = 5"),
                format!(
                    "insert into {t} select 4, 's9', i, 7, '2026-01-02', 1, 0, '', 'k5' \
                     from generate_series(30000, 31000) i"
                ),
            ] {
                rows(c, &sql);
            }
        }
    };
    rows(&mut c, "begin");
    change(&mut c);
    same(&mut c, 40..80);
    rows(&mut c, "rollback");
    same(&mut c, 80..90);
    change(&mut c);
    same(&mut c, 90..130);
    assert_eq!(rows(&mut old, was), before);
    rows(&mut old, "rollback");
    // Without the switch, as a query comes.
    rows(&mut c, "reset enable_seqscan");
    same(&mut c, 130..170);
}

#[test]
fn an_index_alone_gives_the_rows_of_the_table() {
    check(&server::start(Settings::default()));
}

#[test]
fn so_it_does_in_files() {
    let mut store = pscale_store::Settings::default();
    store.txn.fold_bytes = 256 << 10;
    check(&server::start_on(
        server::over_files(store),
        Settings::default(),
    ));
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

/// The rows are gone and their entries are not: who looks one up fails.
#[test]
fn no_row_is_looked_up() {
    let store = server::common::open(&server::common::Disk::default());
    let s = server::start_on(store.clone(), Settings::default());
    let mut c = login(&s);
    rows(
        &mut c,
        "create table t (id int primary key, a int, b text, pad text)",
    );
    let values = "i, i % 5, 'b' || i % 7, 'to be lost'";
    rows(
        &mut c,
        &format!("insert into t select {values} from generate_series(1, 7000) i"),
    );
    for columns in ["a, b", "b"] {
        rows(&mut c, &format!("create index on t ({columns})"));
    }
    rows(&mut c, "create table few (x int)");
    rows(&mut c, "insert into few values (1), (3), (9)");
    assert_eq!(lose(&store, "to be lost"), 7_000);
    for (sql, many) in [
        ("select id from t where a = 1", 1_400),
        ("select id, b, a from t where a = 1 and b > 'b3'", 600),
        ("select b from t where a in (1, 3)", 2_800),
        (
            "select id from t where a = 1 order by a desc, b desc limit 9",
            9,
        ),
        ("select b, id from t where b = 'b2'", 1_000),
        ("select t.id from few join t on t.a = x", 2_800),
        (
            "select x from few where exists (select 1 from t where a = x)",
            2,
        ),
        // Most of the table, which an index's rows are looked up for no more.
        ("select a from t where a >= 0", 7_000),
    ] {
        assert_eq!(rows(&mut c, sql).len(), many, "{sql}");
    }
    assert_eq!(
        rows(&mut c, "select count(*) from t where a < 3"),
        ["row 4200"]
    );
    // Not from the whole table, in which there are none.
    rows(&mut c, "set enable_seqscan = off");
    // Unless it is told not to be: both ways are there.
    let ids = "select id from t where b = 'b2'";
    rows(&mut c, "set enable_indexonlyscan = off");
    assert!(c.query(ids).iter().any(|l| l.contains("XX001")));
    rows(&mut c, "reset enable_indexonlyscan");
    assert_eq!(rows(&mut c, ids).len(), 1_000);
    for sql in [
        "select pad from t where a = 1",
        "select id from t where b = 'b2' and a = 1 and pad > ''",
    ] {
        let said = c.query(sql);
        assert!(
            said.iter().any(|l| l.contains("XX001")),
            "{sql}: {:?}",
            said.last()
        );
    }
}

#[test]
fn a_range_read_in_parts_goes_on_where_it_was() {
    let s = server::start(Settings::default());
    let mut c = login(&s);
    fill(&mut c);
    for back in ["", " desc"] {
        let sql =
            format!("select b, id from t where b between 1 and 40 order by b{back}, id{back}");
        let all = rows(&mut c, &sql);
        assert!(all.len() > 8_000);
        c.query("begin");
        c.send(b'P', format!("\0{sql}\0\0\0").as_bytes());
        c.send(b'B', b"p\0\0\0\0\0\0\0\0");
        let (mut found, mut n) = (Vec::new(), 1_u32);
        let mut d = login(&s);
        while found.len() < all.len() {
            c.send(b'E', &[b"p\0", &n.to_be_bytes()[..]].concat());
            c.send(b'S', &[]);
            found.extend(c.until_ready().into_iter().filter(|l| l.starts_with("row")));
            rows(
                &mut d,
                &format!("update t set b = b + 1 where id = {}", 2 * found.len()),
            );
            n = n * 3 + 1;
        }
        assert!(found == all, "{back}");
        c.query("rollback");
    }
}

/// Two transactions that each read what the other writes cannot both commit, though neither read a row.
#[test]
fn a_serializable_transaction_that_read_an_index_conflicts() {
    let s = server::start(Settings::default());
    let (mut a, mut b) = (login(&s), login(&s));
    rows(
        &mut a,
        "create table t (id int primary key, a int, pad text)",
    );
    rows(&mut a, "create index on t (a)");
    rows(
        &mut a,
        "insert into t select i, i % 100, '' from generate_series(1, 5000) i",
    );
    let mut both = |write: [&str; 2]| {
        for (c, n) in [(&mut a, 1), (&mut b, 2)] {
            rows(c, "begin isolation level serializable");
            assert_eq!(
                rows(c, &format!("select count(*) from t where a = {n}")),
                ["row 50"]
            );
        }
        let mut said = a.query(write[0]);
        said.extend(b.query(write[1]));
        said.extend(a.query("commit"));
        said.extend(b.query("commit"));
        rows(&mut a, "update t set a = id % 100 where a <> id % 100");
        said.iter().any(|l| l.contains("40001"))
    };
    assert!(both([
        "update t set a = 2 where id = 1",
        "update t set a = 1 where id = 2",
    ]));
    // What nobody read may change.
    assert!(!both([
        "update t set pad = 'x' where id = 2",
        "update t set pad = 'x' where id = 1",
    ]));
}
