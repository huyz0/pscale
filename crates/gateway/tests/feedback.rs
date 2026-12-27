//! Joins ordered by what earlier runs counted, through the server (AC-726, AC-727): the sessions of a
//! database share the counts, `EXPLAIN` shows them, and `pscale.plan_feedback` turns them off.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use client::Client;
use pscale_gateway::Settings;
use server::{Running, start};

fn rows(c: &mut Client, sql: &str) -> Vec<String> {
    let a = c.query(sql);
    assert!(a.iter().any(|l| l.starts_with("done")), "{sql}: {a:?}");
    a.iter()
        .filter_map(|l| l.strip_prefix("row ").map(str::to_owned))
        .collect()
}

fn login(server: &Running) -> Client {
    Client::login(&server.addr, &[("database", "o")]).unwrap()
}

fn tables() -> Running {
    tables_of(Settings::default())
}

/// `f` refers to `a` and to `b`. One row of `a` is rare, and all but one of `b` are common.
fn tables_of(settings: Settings) -> Running {
    let server = start(settings);
    let mut c = login(&server);
    for sql in [
        "create table a (id int primary key, kind int)",
        "create table b (id int primary key, kind int)",
        "create table f (id int primary key, a int, b int)",
        "create index f_a on f (a)",
        "create index f_b on f (b)",
        "insert into a select i, case when i = 7 then 1 else 0 end from generate_series(1, 1000) i",
        "insert into b select i, case when i = 9 then 1 else 0 end from generate_series(1, 2000) i",
        "insert into f select i, 1 + i % 1000, 1 + i % 2000 from generate_series(1, 20000) i",
    ] {
        rows(&mut c, sql);
    }
    server
}

/// The join where `a.kind` and `b.kind` are these.
fn join(a: i32, b: i32) -> String {
    format!(
        "select count(*) from f, a, b \
         where f.a = a.id and f.b = b.id and a.kind = {a} and b.kind = {b}"
    )
}

/// The rows that the plan of `sql` takes the scan of `table` to give.
fn rows_of(c: &mut Client, sql: &str, table: &str) -> String {
    let plan = rows(c, &format!("explain {sql}"));
    let line = { plan.iter() }.find(|l| l.contains(&format!(" on {table} ")));
    let line = line.unwrap_or_else(|| panic!("{table}: {plan:#?}"));
    let from = line.find("rows=").expect("an estimate") + 5;
    let rows = line[from..].split(' ').next();
    rows.expect("a number").to_owned()
}

#[test]
fn explain_shows_what_runs_counted_to_every_session() {
    let server = tables();
    let (mut c, mut d) = (login(&server), login(&server));
    let sql = join(1, 0);
    let guess = ["a", "b"].map(|t| rows_of(&mut c, &sql, t));
    assert_ne!(guess, ["1", "1999"]);
    for _ in 0..3 {
        assert_eq!(rows(&mut c, &sql), ["20"]);
    }
    for c in [&mut c, &mut d] {
        assert_eq!(rows_of(c, &sql, "a"), "1");
        // Those of `f` that belong to the one row of `a` have few partners in `b`, each one common.
        let of_b: f64 = rows_of(c, &sql, "b").parse().unwrap();
        assert!(of_b > 500.0, "{of_b}");
        let plan = rows(c, &format!("explain (verbose, costs off) {sql}"));
        let said = plan
            .iter()
            .filter(|l| l.contains("Rows From: earlier runs"));
        assert!(said.count() >= 3, "{plan:#?}");
        let plain = rows(c, &format!("explain (costs off) {sql}"));
        assert!(!plain.iter().any(|l| l.contains("Rows From")), "{plain:#?}");
    }
}

#[test]
fn explain_tells_constants_apart() {
    let server = tables();
    let mut c = login(&server);
    for _ in 0..4 {
        assert_eq!(rows(&mut c, &join(1, 0)), ["20"]);
        assert_eq!(rows(&mut c, &join(0, 0)), ["19970"]);
    }
    assert_eq!(rows_of(&mut c, &join(1, 0), "a"), "1");
    assert_eq!(rows_of(&mut c, &join(0, 0), "a"), "999");
}

#[test]
fn a_join_that_runs_for_each_row_is_not_counted() {
    let server = tables();
    let mut c = login(&server);
    let of = "select id, (select count(*) from a, b, f where f.a = a.id and f.b = b.id \
              and a.kind = g.kind and b.id > g.id) from a g where id < 4";
    for _ in 0..4 {
        assert_eq!(rows(&mut c, of).len(), 3);
    }
    let plan = rows(&mut c, &format!("explain (verbose) {of}"));
    assert!(!plan.iter().any(|l| l.contains("Rows From")), "{plan:#?}");
}

#[test]
fn without_the_setting_plans_are_those_of_guesses_and_nothing_is_counted() {
    let server = tables();
    let mut c = login(&server);
    let sql = join(1, 0);
    let plan = |c: &mut Client| rows(c, &format!("explain (verbose) {sql}"));
    let guessed = plan(&mut c);
    rows(&mut c, "set pscale.plan_feedback = off");
    for _ in 0..3 {
        assert_eq!(rows(&mut c, &sql), ["20"]);
    }
    assert_eq!(plan(&mut c), guessed);
    // Nor did it tell those who have the setting.
    let mut d = login(&server);
    assert_eq!(plan(&mut d), guessed);
    for _ in 0..3 {
        assert_eq!(rows(&mut d, &sql), ["20"]);
    }
    assert_ne!(plan(&mut d), guessed);
    assert_eq!(plan(&mut c), guessed);
    assert_eq!(rows(&mut d, "show pscale.plan_feedback"), ["on"]);
}

#[test]
fn constants_that_take_turns_have_the_right_answers() {
    let server = tables();
    let mut c = login(&server);
    for _ in 0..12 {
        assert_eq!(rows(&mut c, &join(1, 0)), ["20"]);
        assert_eq!(rows(&mut c, &join(0, 1)), ["10"]);
        assert_eq!(rows(&mut c, &join(1, 1)), ["0"]);
        assert_eq!(rows(&mut c, &join(0, 0)), ["19970"]);
        assert_eq!(rows(&mut c, &join(3, 0)), ["0"]);
        assert_eq!(rows(&mut c, &join(0, 3)), ["0"]);
    }
}

#[test]
fn a_prepared_join_counts_as_the_setting_of_its_run_says() {
    let server = tables();
    let (mut c, mut d) = (login(&server), login(&server));
    let prepare = format!("prepare p as {}", join(1, 0));
    for c in [&mut c, &mut d] {
        rows(c, &prepare);
    }
    for _ in 0..3 {
        assert_eq!(rows(&mut c, "execute p"), ["20"]);
        assert_eq!(rows(&mut d, "execute p"), ["20"]);
    }
    // Prepared before the setting was turned off, it no longer counts.
    rows(&mut c, "create table g (id int primary key, kind int)");
    rows(
        &mut c,
        "insert into g select i, 0 from generate_series(1, 1000) i",
    );
    let sql = "select count(*) from a, g where a.id = g.id and a.kind = 0 and g.kind = 0";
    rows(&mut c, &format!("prepare q as {sql}"));
    let guess = rows(&mut d, &format!("explain {sql}"));
    rows(&mut c, "set pscale.plan_feedback = off");
    assert_eq!(rows(&mut c, "execute q"), ["999"]);
    assert_eq!(rows(&mut d, &format!("explain {sql}")), guess);
    rows(&mut c, "set pscale.plan_feedback = on");
    assert_eq!(rows(&mut c, "execute q"), ["999"]);
    assert_ne!(rows(&mut d, &format!("explain {sql}")), guess);
}

#[test]
fn a_session_without_room_for_a_better_plan_keeps_its_own() {
    let server = tables_of(Settings {
        session_memory: 1 << 20,
        ..Settings::default()
    });
    let mut c = login(&server);
    rows(&mut c, &format!("prepare p as {}", join(1, 0)));
    // Takes what is left, but for less than a KiB.
    for (size, of) in [(100 << 10, "b"), (10 << 10, "c"), (1 << 10, "d")] {
        let long = "x".repeat(size);
        let full = (0..12).any(|i| {
            c.send(b'P', format!("{of}{i}\0select '{long}'\0\0\0").as_bytes());
            c.send(b'S', &[]);
            c.until_ready()[0].contains("| C 53200 |")
        });
        assert!(full, "{of}");
    }
    for _ in 0..5 {
        assert_eq!(rows(&mut c, "execute p"), ["20"]);
    }
    rows(&mut c, "create table more (id int)");
    let changed = c.query("alter table a add column more int");
    assert_eq!(changed[0], "done ALTER TABLE");
    // One that no longer stands has to be made.
    let end = c.query("execute p");
    assert!(end[0].contains("| C 53200 |"), "{end:?}");
}

#[test]
fn two_databases_share_no_counts() {
    let server = tables();
    let mut c = login(&server);
    rows(&mut c, "create database other");
    let mut o = Client::login(&server.addr, &[("database", "other")]).unwrap();
    rows(&mut o, "create table a (id int primary key, kind int)");
    rows(&mut o, "create table b (id int primary key, kind int)");
    let sql = "select count(*) from a, b where a.id = b.id and a.kind = 0 and b.kind = 0";
    rows(
        &mut o,
        "insert into a select i, 0 from generate_series(1, 1000) i",
    );
    rows(
        &mut o,
        "insert into b select i, 0 from generate_series(1, 2000) i",
    );
    let guess = rows(&mut c, &format!("explain verbose {sql}"));
    for _ in 0..3 {
        assert_eq!(rows(&mut o, sql), ["1000"]);
    }
    assert_eq!(rows(&mut c, &format!("explain verbose {sql}")), guess);
    let of_other = rows(&mut o, &format!("explain verbose {sql}"));
    assert!(of_other.iter().any(|l| l.contains("Rows From")));
}
