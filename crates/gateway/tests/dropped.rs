//! What a dropped table or index and a table's old rows took goes from the object store, though nobody
//! asks for it and nothing else is written (AC-513, AC-515).

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use std::time::Duration;

use client::Client;
use pscale_blob::Transport;
use pscale_gateway::Settings;
use server::{Running, cell};

/// A server over files whose dead rows are merged away in time and for nothing else.
struct Files {
    cell: cell::Cell,
    addr: String,
    _server: Running,
}

impl Files {
    fn start() -> Self {
        let mut cell = cell::Cell::default();
        cell.fold = pscale_fold::Settings::default();
        let server = server::start_on(cell.open(cell::small()), Settings::default());
        let addr = server.addr.clone();
        Files {
            cell,
            addr,
            _server: server,
        }
    }

    fn client(&self) -> Client {
        Client::login(&self.addr, &[("database", "o")]).unwrap()
    }

    /// The bytes of the files.
    fn bytes(&self) -> usize {
        let page = server::common::run(self.cell.objects.list("", None)).unwrap();
        let files = page.keys.iter().filter(|k| k.as_str().contains("/sst/"));
        files
            .filter_map(|k| self.cell.objects.peek(k))
            .map(|b| b.len())
            .sum()
    }

    /// A day goes by, and all that is due in it is done.
    fn day(&self) {
        for _ in 0..12 {
            self.cell.clock.jump(Duration::from_secs(2 * 3600));
            let mut before = self.cell.served();
            loop {
                std::thread::sleep(Duration::from_millis(15));
                let now = self.cell.served();
                if now == before {
                    break;
                }
                before = now;
            }
        }
    }

    fn week(&self) {
        (0..7).for_each(|_| self.day());
    }
}

fn done(c: &mut Client, sql: &str) -> Vec<String> {
    let answer = c.query(sql);
    let failed = answer.iter().any(|l| l.starts_with("error"));
    assert!(!failed, "{sql}: {answer:?}");
    answer
}

const MADE: &[&str] = &[
    "create table kept (a int primary key, b text)",
    "insert into kept select i, md5(i::text) from generate_series(1, 200) i",
    "create table t (a int primary key, b text, c text unique, d int)",
];
const ROWS: &str = "insert into t select i, repeat(md5(i::text), 4), md5((-i)::text), i
    from generate_series(1, 2000) i";
const INDEX: &str = "create index i on t (b)";

/// The bytes a week after `then`, on a server with `rows` in table `t` and one without them.
fn left(rows: bool, then: &[&str]) -> usize {
    let f = Files::start();
    let mut c = f.client();
    MADE.iter().for_each(|sql| drop(done(&mut c, sql)));
    if rows {
        done(&mut c, ROWS);
    }
    done(&mut c, INDEX);
    f.day();
    if rows {
        assert!(f.bytes() > 200_000, "{}", f.bytes());
    }
    then.iter().for_each(|sql| drop(done(&mut c, sql)));
    f.week();
    let kept = done(&mut c, "select count(*), max(b) from kept");
    assert!(kept.iter().any(|l| l.contains("200")), "{kept:?}");
    f.bytes()
}

/// AC-513.
#[test]
fn a_dropped_table_leaves_nothing() {
    let never = left(false, &["drop table t"]);
    let dropped = left(true, &["drop table t"]);
    assert!(dropped < never + 300, "{dropped} and {never}");
}

/// AC-513: the tables of a dropped schema.
#[test]
fn a_dropped_schema_leaves_nothing() {
    let all = &["alter table t set schema s", "drop schema s cascade"];
    let all = [&["create schema s"][..], all].concat();
    let (never, dropped) = (left(false, &all), left(true, &all));
    assert!(dropped < never + 300, "{dropped} and {never}");
}

/// AC-513: with rows of the same transaction, and a drop that is undone.
#[test]
fn what_a_transaction_wrote_and_dropped_leaves_nothing() {
    let all = &[
        "create table u (a int primary key, b text)",
        "begin",
        "insert into u select i, repeat(md5(i::text), 9) from generate_series(1, 1000) i",
        "savepoint s",
        "drop table t",
        "drop table u",
        "rollback to s",
        "insert into u select i, repeat(md5(i::text), 9) from generate_series(1001, 2000) i",
        "drop table u",
        "drop table t",
        "commit",
    ];
    let (never, dropped) = (left(false, &["drop table t"]), left(true, all));
    assert!(dropped < never + 600, "{dropped} and {never}");
}

/// AC-513: what a definition leaves behind is what a table has that was made so.
#[test]
fn a_changed_table_takes_what_it_has() {
    let all = "delete from t";
    for change in [
        // The rows are written anew, and the index over the column; twice, so that there is an old number.
        &[
            "alter table t alter d type bigint",
            "alter table t alter b type varchar(200), alter d type int",
        ][..],
        &["alter table t drop constraint t_pkey"],
        &["drop index i"],
        &["alter table t drop constraint t_c_key"],
        &["alter table t drop b"],
        &["truncate t", "insert into t values (1, 'b', 'c', 2)"],
    ] {
        let with = |rows| {
            let mut then = change.to_vec();
            then.push(all);
            left(rows, &then)
        };
        let (never, changed) = (with(false), with(true));
        assert!(changed < never + 600, "{change:?}: {changed} and {never}");
    }
}

/// AC-515: who began before reads on, and holds the rows; an undone drop takes none.
#[test]
fn a_snapshot_from_before_reads_the_rows() {
    let f = Files::start();
    let (mut c, mut old) = (f.client(), f.client());
    MADE.iter().for_each(|sql| drop(done(&mut c, sql)));
    done(&mut c, ROWS);
    done(&mut c, "begin");
    done(&mut c, "drop table t");
    done(&mut c, "rollback");
    f.week();
    let sum = "select sum(d), min(b), max(c) from t";
    let before = done(&mut c, sum)[1].clone();
    done(&mut old, "begin isolation level repeatable read");
    done(
        &mut old,
        "declare rows cursor for select a, b from t order by a",
    );
    assert_eq!(done(&mut old, sum)[1], before);
    let full = f.bytes();
    done(&mut c, "drop table t");
    f.week();
    assert!(f.bytes() >= full, "{} of {full}", f.bytes());
    let rows = done(&mut old, "fetch all from rows");
    assert_eq!(rows.iter().filter(|l| l.starts_with("row")).count(), 2_000);
    done(&mut old, "commit");
    f.day();
    assert!(f.bytes() < full / 5, "{} of {full}", f.bytes());
}
