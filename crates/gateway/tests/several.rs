//! Several keys of an index that is not unique: how many rows each has decides how it is read.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use client::Client;
use pscale_gateway::Settings;
use std::time::{Duration, Instant};

/// How many rows key `c` has: none, a few, more than a batch takes of one key, or more than a chunk.
fn rows(c: usize) -> usize {
    match c {
        30 => 3_000,
        _ if c % 10 == 7 => 300,
        _ if c % 10 == 8 => 70,
        _ => c % 4,
    }
}

fn got(lines: &[String]) -> Vec<&str> {
    lines
        .iter()
        .filter_map(|l| l.strip_prefix("row "))
        .collect()
}

/// AC-291: what a list of keys and a join by keys give, forwards and backwards, whole, up to a limit
/// and a few rows at a time, with rows in files and in memory.
#[test]
fn keys_of_an_index_give_all_their_rows_however_many() {
    let mut settings = pscale_store::Settings::default();
    settings.txn.fold_bytes = 64 << 10;
    let (store, cell) = server::over_cell(settings);
    let server = server::start_on(store, Settings::default());
    let mut c = Client::login(&server.addr, &[("database", "o")]).unwrap();
    c.query("create table t (a int primary key, c int, b text)");
    c.query("create index on t (c)");
    let mut all: Vec<_> = (0..100)
        .flat_map(|c| (0..rows(c)).map(move |i| (c, c * 10_000 + i)))
        .collect();
    // A key's rows come from several files, and the last ones are in memory.
    all.sort_by_key(|(_, a)| a * 7_919 % 10_007);
    let long = "x".repeat(60);
    for some in all.chunks(500) {
        let some: Vec<_> = some
            .iter()
            .map(|(c, a)| format!("({a},{c},'{long}')"))
            .collect();
        let done = c.query(&format!("insert into t values {}", some.join(",")));
        assert_eq!(done[0], format!("done INSERT 0 {}", some.len()));
    }
    c.query("create table s (k int)");
    c.query("insert into s select g from generate_series(0, 99) g");
    let until = Instant::now() + Duration::from_secs(20);
    while cell.served()[1] == 0 {
        assert!(Instant::now() < until, "no file was written");
        std::thread::sleep(Duration::from_millis(5));
    }
    all.sort();
    let of = |keys: &[usize]| -> Vec<String> {
        let some = all.iter().filter(|(c, _)| keys.contains(c));
        some.map(|(c, a)| format!("{c} | {a}")).collect()
    };
    let every: Vec<usize> = (0..100).collect();
    let few: Vec<usize> = (0..100).filter(|c| rows(*c) < 4).collect();
    let lists = [&every[..], &few, &[30], &[7, 8, 17], &[0, 4, 200]];
    // Each row looked up, and answered by the index, which has all that is read.
    let both = ["off", "on"].map(|on| lists.map(|keys| (on, keys)));
    for (on, keys) in both.into_iter().flatten() {
        c.query(&format!("set enable_indexonlyscan = {on}"));
        let want = of(keys);
        let list = keys
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!("select c, a from t where c in ({list}) order by c");
        // Rows of one key come in the order of the index, which is that of the primary key.
        assert_eq!(got(&c.query(&sql)), want, "{list}");
        let mut back = want.clone();
        back.reverse();
        assert_eq!(
            got(&c.query(&format!("{sql} desc, a desc"))),
            back,
            "{list}"
        );
        for limit in [1, 5, 100] {
            let some = got(&c.query(&format!("{sql} limit {limit}"))).join(";");
            assert_eq!(some, want[..limit.min(want.len())].join(";"), "{list}");
        }
        let join = format!("select c, a from s join t on c = k where k in ({list})");
        let mut joined: Vec<String> = got(&c.query(&join))
            .iter()
            .map(ToString::to_string)
            .collect();
        joined.sort_by_key(|r| r.split_once(" | ").unwrap().1.parse::<usize>().unwrap());
        assert_eq!(joined, want, "{list}");

        c.query("begin");
        c.send(b'P', &[b"\0", sql.as_bytes(), b"\0\0\0"].concat());
        c.send(b'B', b"p\0\0\0\0\0\0\0\0");
        let mut pieces = vec![];
        for _ in 0..=want.len() / 97 {
            c.send(b'E', b"p\0\0\0\0\x61");
            c.send(b'S', &[]);
            pieces.extend(c.until_ready());
        }
        assert_eq!(got(&pieces), want, "{list} in pieces");
        c.query("commit");
    }
}
