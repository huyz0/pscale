//! What a server answers that no recording of Postgres can hold: its own databases and settings.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use client::Client;
use pscale_gateway::{Gateway, Settings};
use pscale_wire::Service as _;

fn login(server: &server::Running, database: &str) -> Result<Client, String> {
    Client::login(&server.addr, &[("database", database)])
}

#[test]
fn a_database_is_made_and_is_apart_from_the_others() {
    let server = server::start(Settings::default());
    let mut c = login(&server, "o").unwrap();
    c.query("create table t (a int primary key)");
    assert_eq!(
        c.query("create database other"),
        ["done CREATE DATABASE", "ready I"]
    );
    let again = c.query("create database other");
    assert!(
        again[0].contains("C 42P04 | M database \"other\" already exists"),
        "{again:?}"
    );
    c.query("begin read only");
    let refused = c.query("create database third");
    assert!(refused[0].contains("C 25001"), "{refused:?}");
    c.query("rollback");
    let mut o = login(&server, "other").unwrap();
    assert!(o.query("select * from t")[0].contains("C 42P01"));
    let e = login(&server, "third").err().unwrap();
    assert!(
        e.contains("C 3D000 | M database \"third\" does not exist"),
        "{e}"
    );
}

#[test]
fn show_all_lists_every_setting_in_order() {
    let server = server::start(Settings::default());
    let mut c = login(&server, "o").unwrap();
    c.query("set work_mem = '7MB'");
    let all = c.query("show all");
    assert_eq!(
        all[0],
        "columns name:25:-1:-1:0 setting:25:-1:-1:0 description:25:-1:-1:0"
    );
    let rows: Vec<&str> = all.iter().filter_map(|l| l.strip_prefix("row ")).collect();
    let name = |r: &&str| r.split(" | ").next().unwrap().to_ascii_lowercase();
    let names: Vec<String> = rows.iter().map(name).collect();
    assert!(names.is_sorted() && names.len() > 100, "{names:?}");
    let work_mem = rows.iter().find(|r| r.starts_with("work_mem |")).unwrap();
    assert!(work_mem.starts_with("work_mem | 7MB | "), "{work_mem}");
}

/// A value longer than any key can be still compares with keys; Postgres 17 gives these answers.
#[test]
fn a_value_longer_than_any_key_is_compared_with_keys() {
    let server = server::start(Settings::default());
    let mut c = login(&server, "o").unwrap();
    c.query("create table k (a text primary key, v int)");
    c.query("create index k_v on k (v, a)");
    c.query("insert into k values ('a', 1), ('b', 2), ('c', 2)");
    let long = |c: &str| format!("'{}'", c.repeat(9_000));
    let (a, b) = (long("a"), long("b"));
    for (sql, want) in [
        (
            format!("select v from k where a > {a}"),
            "row 2|row 2|done SELECT 2",
        ),
        (format!("select v from k where a = {a}"), "done SELECT 0"),
        (
            format!("select a from k where v = 2 and a <= {b}"),
            "row b|done SELECT 1",
        ),
        (
            format!("select a from k where v = 2 and a >= {b}"),
            "row c|done SELECT 1",
        ),
        (format!("update k set v = 3 where a = {b}"), "done UPDATE 0"),
        (
            format!("delete from k where a < {b} returning a"),
            "row a|row b|done DELETE 2",
        ),
        (format!("insert into k values ({a}, 1)"), "54000"),
    ] {
        let got = c.query(&sql);
        let got: Vec<&String> = got.iter().filter(|l| !l.starts_with("columns")).collect();
        let got = got.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("|");
        assert!(got.contains(want), "{}: {got}", &sql[..40]);
    }
}

struct Still;

impl pscale_sim::Clock for Still {
    fn now(&self) -> pscale_sim::SimTime {
        pscale_sim::SimTime::from_nanos(1)
    }
}

/// Whoever could work out the salt sent for an unknown user would know which users there are.
#[test]
fn an_unknown_users_salt_comes_from_the_nodes_secret() {
    server::common::run(async {
        let store = server::common::open(&server::common::Disk::default());
        let users = BTreeMap::new();
        let g = Gateway::new(
            store,
            Still,
            users,
            [7; 32],
            server::random,
            Settings::default(),
        );
        assert_eq!(g.mock_secret(), [7; 32]);
    });
}

/// A planner setting takes effect at the next statement: rows come in the order of what is read.
#[test]
fn a_planner_setting_changes_the_next_plan() {
    let server = server::start(Settings::default());
    let mut c = login(&server, "o").unwrap();
    c.query("create table t (a int primary key, b int)");
    let rows: Vec<String> = (0..5_000).map(|i| format!("({i},{})", 5_000 - i)).collect();
    c.query(&format!("insert into t values {}", rows.join(",")));
    c.query("create index on t (b)");
    let some = "select a from t where b between 10 and 11";
    let (by_index, by_table) = (["row 4990", "row 4989"], ["row 4989", "row 4990"]);
    assert_eq!(c.query(some)[1..3], by_index);
    c.query("set enable_indexscan = off");
    assert_eq!(c.query(some)[1..3], by_table);
    c.query("reset enable_indexscan");
    assert_eq!(c.query(some)[1..3], by_index);
}

/// A row limit past one batch of the executor's holds over all of them.
#[test]
fn a_portal_stops_at_a_limit_of_many_batches() {
    let server = server::start(Settings::default());
    let mut c = login(&server, "o").unwrap();
    c.query("create table t (a int primary key)");
    let rows: Vec<String> = (0..9_000).map(|i| format!("({i})")).collect();
    c.query(&format!("insert into t values {}", rows.join(",")));
    c.query("begin");
    c.send(b'P', b"\0select a from t\0\0\0");
    c.send(b'B', b"p\0\0\0\0\0\0\0\0");
    let mut fetch = |n: u32| {
        c.send(b'E', &[b"p\0", &n.to_be_bytes()[..]].concat());
        c.send(b'S', &[]);
        let end = c.until_ready();
        let rows = end.iter().filter(|l| l.starts_with("row ")).count();
        (rows, end[end.len() - 2].clone())
    };
    assert_eq!(fetch(7_000), (7_000, "suspended".into()));
    assert_eq!(fetch(7_000), (2_000, "done SELECT 2000".into()));
}

/// The rows of a page are plaintext: whoever takes a database's key back finds no page held by a
/// client that will ask for more later, or not. The portal reads on all the same.
#[test]
fn a_suspended_portal_holds_no_page_of_the_cache() {
    let mut settings = pscale_store::Settings::default();
    settings.txn.fold_bytes = 64 << 10;
    let (store, cell) = server::over_cell(settings);
    let server = server::start_on(store, Settings::default());
    let mut c = login(&server, "o").unwrap();
    c.query("create table t (a int primary key, b text, c int)");
    c.query("create index on t (c)");
    let long = "x".repeat(200);
    let rows: Vec<String> = (0..3_000)
        .map(|i| format!("({i},'{i}{long}',{i})"))
        .collect();
    c.query(&format!("insert into t values {}", rows.join(",")));
    let cache = &cell.caches[0];
    let until = Instant::now() + Duration::from_secs(20);
    while cell.served()[1] == 0 {
        assert!(Instant::now() < until, "no file was written");
        std::thread::sleep(Duration::from_millis(5));
    }
    // Rows are read from a file only once those in memory have made way for it.
    while (0..100_000).all(|db| cache.revoke(db).unlinked_entries == 0) {
        assert!(Instant::now() < until, "no file is read");
        c.query("select a, b from t");
    }
    let some: Vec<String> = (0..2_900).map(|i| i.to_string()).collect();
    for (sql, n) in [
        ("select a, b from t", 3_000),
        (
            "select x.a, y.b from t x join t y on x.a = y.a where x.a >= 0 limit 2900",
            2_900,
        ),
        ("select a, b from t order by c limit 2900", 2_900),
        (
            &format!("select a, b from t where a in ({})", some.join(",")),
            2_900,
        ),
    ] {
        c.query("begin");
        c.send(b'P', &[b"\0", sql.as_bytes(), b"\0\0\0"].concat());
        c.send(b'B', b"p\0\0\0\0\0\0\0\0");
        c.send(b'E', b"p\0\0\0\0\x0a");
        c.send(b'S', &[]);
        let first = c.until_ready();
        assert_eq!(first[first.len() - 2], "suspended", "{first:?}");
        // Folds of a moment ago may hold some still.
        let mut unlinked = 0;
        let held = |unlinked: &mut u64| {
            let all = (0..100_000).map(|db| cache.revoke(db));
            all.fold(0, |n, r| {
                *unlinked += r.unlinked_entries;
                n + r.pinned
            })
        };
        let until = Instant::now() + Duration::from_secs(5);
        while held(&mut unlinked) > 0 {
            assert!(Instant::now() < until, "{sql}: pages are held");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(unlinked > 0, "{sql}: it read no file");
        c.send(b'E', b"p\0\0\0\0\0");
        c.send(b'S', &[]);
        let rest = c.until_ready();
        let got: Vec<_> = first
            .iter()
            .chain(&rest)
            .filter(|l| l.starts_with("row "))
            .collect();
        assert_eq!(got.len(), n, "{sql}");
        assert!(
            (0..n).all(|i| *got[i] == format!("row {i} | {i}{long}")),
            "{sql}"
        );
        c.query("commit");
    }
}

/// AC-269: how many rows are read for one that is wanted, told by what the cache has after it: each
/// row lies in a block of its own.
#[test]
fn an_index_scan_reads_few_rows_that_nobody_wants() {
    let mut settings = pscale_store::Settings::default();
    settings.txn.fold_bytes = 64 << 10;
    let (store, cell) = server::over_cell(settings);
    let server = server::start_on(store, Settings::default());
    let mut c = login(&server, "o").unwrap();
    c.query("create table t (a int primary key, b text, c int)");
    c.query("create index on t (c)");
    let long = "x".repeat(40_000);
    for i in 0..100 {
        c.query(&format!(
            "insert into t values ({i},'{long}',{})",
            i * 37 % 100
        ));
    }
    // The last rows may be in memory only.
    c.query("create table u (a int primary key, b text)");
    c.query(&format!("insert into u values (1,'{long}{long}{long}')"));
    let cache = &cell.caches[0];
    let until = Instant::now() + Duration::from_secs(20);
    let mut blocks = |sql: &str, rows: usize| {
        (0..100_000).for_each(|db| _ = cache.revoke(db));
        let before = cache.stats().page_bytes;
        let got = c.query(sql);
        let got = got.iter().filter(|l| l.starts_with("row ")).count();
        assert_eq!(got, rows, "{sql}");
        cache.stats().page_bytes.saturating_sub(before) / 40_000
    };
    let all = "select length(b) from t order by c";
    while blocks(all, 100) < 100 {
        assert!(Instant::now() < until, "{} blocks", blocks(all, 100));
        std::thread::sleep(Duration::from_millis(5));
    }
    // Some room for the scan of the index, and for the parts of a file that tell where rows are.
    for limit in [1, 3, 6] {
        let n = blocks(&format!("{all} limit {limit}"), limit);
        assert!((limit..limit + 4).contains(&(n as usize)), "{limit}: {n}");
    }
}

/// Memory keeps what an open snapshot may look for, so an idle block that holds none lets it be
/// written to files and freed. At READ COMMITTED only its open portals hold one.
#[test]
fn an_idle_block_holds_only_what_its_portals_read() {
    let mut settings = pscale_store::Settings::default();
    settings.txn.max_memory_bytes = 4 << 20;
    settings.txn.fold_bytes = 1 << 20;
    let server = server::start_on(server::over_files(settings), Settings::default());
    let (mut c, mut writer) = (login(&server, "o").unwrap(), login(&server, "o").unwrap());
    c.query("create table t (a int primary key, b text)");
    let rows: Vec<String> = (0..5_000).map(|i| format!("({i},'old')")).collect();
    c.query(&format!("insert into t values {}", rows.join(",")));
    // Whether twenty versions of the last row, of which six fill the memory, went through it,
    // each within `wait` seconds.
    let mut rewrite = |wait| {
        let long = "x".repeat(600 << 10);
        (0..20).all(|i| {
            let since = Instant::now();
            loop {
                let end = writer.query(&format!("update t set b = '{i}{long}' where a = 4999"));
                if end[0] == "done UPDATE 1" {
                    return true;
                }
                assert!(end[0].contains("| C 53200 |"), "{end:?}");
                if since.elapsed() > Duration::from_secs(wait) {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        })
    };
    c.query("begin; select count(*) from t");
    assert!(rewrite(20), "READ COMMITTED sees a snapshot a statement");
    c.query("rollback; begin isolation level repeatable read; select count(*) from t");
    assert!(!rewrite(1), "REPEATABLE READ reads the first one again");
    c.query("rollback");
    let freed = (0..2_000).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        c.query("update t set b = 'old' where a = 4999")[0] == "done UPDATE 1"
    });
    assert!(freed, "the memory stays full");
    c.query("begin");
    c.send(b'P', b"\0select a, b from t\0\0\0");
    c.send(b'B', b"p\0\0\0\0\0\0\0\0");
    c.send(b'E', b"p\0\0\0\0\x01");
    c.send(b'S', &[]);
    c.until_ready();
    c.query("select 1");
    assert!(!rewrite(1), "the portal reads on");
    c.send(b'E', b"p\0\0\0\0\0");
    c.send(b'S', &[]);
    let end = c.until_ready();
    assert_eq!(end[end.len() - 3], "row 4999 | old");
    c.send(b'C', b"Pp\0");
    c.send(b'S', &[]);
    c.until_ready();
    assert!(rewrite(20), "the portal is closed");
}

/// Each byte of a query's text or message becomes a part of many more.
#[test]
fn a_parameter_that_takes_more_memory_than_a_query_may_is_refused() {
    let settings = Settings {
        query_memory: 1 << 20,
        ..Settings::default()
    };
    let server = server::start(settings);
    let mut c = login(&server, "o").unwrap();
    let mut run = |format: u16, value: &[u8]| {
        c.send(b'P', b"\0select numnode($1)\0\0\x01\0\0\x0e\x1f");
        let mut bind = b"\0\0\0\x01".to_vec();
        bind.extend(format.to_be_bytes());
        bind.extend([0, 1]);
        bind.extend((value.len() as u32).to_be_bytes());
        bind.extend(value);
        c.send(b'B', &[&bind[..], &[0, 0]].concat());
        c.send(b'E', b"\0\0\0\0\0");
        c.send(b'S', b"");
        c.until_ready().join("\n")
    };
    let text = |n: usize| format!("a{}", "&a".repeat(n)).into_bytes();
    let binary = |n: u32| {
        let not = [2, 1].repeat(n as usize);
        [&(n + 1).to_be_bytes()[..], &not, b"\x01\0\0a\0"].concat()
    };
    assert!(run(0, &text(99)).contains("row 199\n"));
    assert!(run(1, &binary(99)).contains("row 100\n"));
    assert!(run(0, &text(100_000)).contains("| C 53200 |"));
    assert!(run(1, &binary(100_000)).contains("| C 53200 |"));
    // The element 0 is -0's equal in an array too.
    c.query("create extension if not exists vector");
    let found = c.query("select array_position(array['[1]', '[0]'::vector], '[-0]')");
    assert_eq!(found[1], "row 2");
}
