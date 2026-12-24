//! Scans by an index and joins by key that read the whole table where they find many of its rows
//! (AC-280, AC-281): the rows are those of a table without indexes, whichever way they are read. A
//! scan shows its way by the order of its rows.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use client::Client;
use pscale_gateway::Settings;
use pscale_sim::Entropy;
use server::Running;

const ROWS: u64 = 60_000;

fn login(s: &Running) -> Client {
    Client::login(&s.addr, &[("database", "o")]).unwrap()
}

fn rows(c: &mut Client, sql: &str) -> Vec<String> {
    let a = c.query(sql);
    assert!(a.iter().any(|l| l.starts_with("done")), "{sql}: {a:?}");
    a.into_iter().filter(|l| l.starts_with("row")).collect()
}

/// `t` with indexes and `u`, the same without. `a` has a hundred values all over the table, `b` a
/// hundred others and nulls, `c` a hundred, each in one place, from the last to the first.
fn fill(c: &mut Client) {
    for t in ["t", "u"] {
        let columns = "id int primary key, a int, b int, c int";
        rows(c, &format!("create table {t} ({columns})"));
        for part in 0..ROWS / 2_000 {
            let (from, to) = (part * 2_000, (part + 1) * 2_000 - 1);
            let values = "i, i * 7919 % 100, nullif(i * 31 % 101, 100), 99 - i / 600";
            let of = format!("generate_series({from}, {to}) i");
            rows(c, &format!("insert into {t} select {values} from {of}"));
        }
        rows(c, &format!("update {t} set b = b where id % 7 = 0"));
    }
    for (name, columns) in [("t_a", "a"), ("t_b_a", "b, a"), ("t_c", "c")] {
        rows(c, &format!("create index {name} on t ({columns})"));
    }
    rows(c, "create table few (k int, v int)");
    rows(
        c,
        "insert into few select i % 4, i from generate_series(1, 9) i",
    );
}

fn random(r: &mut Entropy) -> String {
    let (n, m) = (r.below(100), r.below(100));
    let of = [
        format!("a = {n}"),
        format!("a < {n}"),
        format!("a >= {n} and 100 / (a + 1) >= 0"),
        format!("a in ({n}, {m}, 3, 4, 5, 6, 7)"),
        format!("a = any('{{{n}, {m}, null, 3, 4, 5, 6, 7, 8, 9}}') and b <> {m}"),
        format!("b = {n}"),
        format!("b > {n} and b <= {m}"),
        format!("b = {n} and a > {m}"),
        "b is not null".to_owned(),
        format!("c > {n}"),
        format!("c between {n} and {}", n + r.below(40)),
        format!("a in (select k from few where v < {n})"),
        "id in (select v * 11 from few)".to_owned(),
    ];
    of[r.below(of.len() as u64) as usize].clone()
}

/// The same rows of both tables, for random conditions, plain and prepared.
fn same(c: &mut Client, seeds: std::ops::Range<u64>) {
    for seed in seeds {
        let filter = random(&mut Entropy::new(seed));
        let mut of = |t: &str| rows(c, &format!("select * from {t} where {filter} order by id"));
        let (all, some) = (of("u"), of("t"));
        assert!(
            all == some,
            "{seed}: {filter}: {} of {}",
            some.len(),
            all.len()
        );
        let join = |t: &str| {
            let on = format!("{t} join few on {t}.a = few.k where {filter}");
            format!("select count(*), sum(id), sum(v) from {on}")
        };
        let (all, some) = (rows(c, &join("u")), rows(c, &join("t")));
        assert_eq!(all, some, "{seed}: {filter}");
    }
}

/// Whether a scan of `t` gave its rows in the table's order. It reads a column that no index has beside
/// the others, so rows are looked up.
fn whole(c: &mut Client, rest: &str) -> bool {
    let of = |l: &String| {
        let digits: String = l.chars().filter(char::is_ascii_digit).collect();
        digits.parse::<u64>().unwrap()
    };
    let ids: Vec<u64> = rows(
        c,
        &format!("select id, nullif(a + b + c, a + b + c) from t where {rest}"),
    )
    .iter()
    .map(of)
    .collect();
    assert!(ids.len() > 1, "{rest}");
    ids.is_sorted()
}

fn check(s: &Running) {
    let mut c = login(s);
    fill(&mut c);
    // Rows all over the table: from about one in 12 of them on.
    assert!(whole(&mut c, "a < 12"));
    assert!(whole(&mut c, "a in (12, 11, 10, 9, 8, 7, 6, 5, 4, 3)"));
    assert!(whole(&mut c, "b > 50"));
    assert!(!whole(&mut c, "a < 3"));
    // Rows side by side: from about a quarter on.
    assert!(whole(&mut c, "c < 40"));
    assert!(!whole(&mut c, "c < 12"));
    // Few of them are wanted.
    assert!(!whole(&mut c, "a < 12 limit 900"));
    rows(&mut c, "set enable_seqscan = off");
    assert!(!whole(&mut c, "a < 12"));
    assert!(!whole(&mut c, "a in (12, 11, 10, 9, 8, 7, 6, 5, 4, 3)"));
    rows(&mut c, "reset enable_seqscan");
    rows(&mut c, "begin isolation level serializable");
    assert!(!whole(&mut c, "a < 12"));
    rows(&mut c, "commit");
    same(&mut c, 0..16);
    // Rows of its own, and changes by what a broad scan finds.
    rows(&mut c, "begin");
    for t in ["t", "u"] {
        rows(
            &mut c,
            &format!("update {t} set a = a + 1, c = 7 where a between 20 and 40"),
        );
        rows(&mut c, &format!("delete from {t} where b < 9"));
        rows(
            &mut c,
            &format!("insert into {t} select i, 5, 5, 5 from generate_series(60001, 61000) i"),
        );
    }
    same(&mut c, 16..24);
    rows(&mut c, "rollback");
    same(&mut c, 24..28);
}

#[test]
fn a_broad_scan_reads_the_table_and_finds_the_same_rows() {
    check(&server::start(Settings::default()));
}

#[test]
fn so_does_one_of_rows_in_files() {
    let mut store = pscale_store::Settings::default();
    store.txn.fold_bytes = 256 << 10;
    check(&server::start_on(
        server::over_files(store),
        Settings::default(),
    ));
}
