//! What a server answers that no recording of Postgres can hold: its own databases and settings.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use client::Client;
use pscale_gateway::Settings;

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
