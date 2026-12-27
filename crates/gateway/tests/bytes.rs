//! `pg_relation_size` and its like, of what is only in memory. Of files, `crates/store/tests/weigh.rs` tells.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use client::Client;
use pscale_gateway::Settings;
use server::start;

fn number(c: &mut Client, sql: &str) -> i64 {
    let a = c.query(&format!("select {sql}"));
    let row = a.iter().find_map(|l| l.strip_prefix("row "));
    row.unwrap_or_else(|| panic!("{sql}: {a:?}"))
        .parse()
        .unwrap()
}

fn done(c: &mut Client, sql: &str) {
    let a = c.query(sql);
    assert!(a.iter().any(|l| l.starts_with("done")), "{sql}: {a:?}");
}

#[test]
fn a_size_is_that_of_the_rows_and_of_the_entries() {
    let server = start(Settings::default());
    let mut c = Client::login(&server.addr, &[("database", "o")]).unwrap();
    done(&mut c, "create table t (id int primary key, v int, s text)");
    done(&mut c, "create index t_v on t (v)");
    done(&mut c, "create index t_s on t (s)");
    done(&mut c, "create table other (id int primary key, s text)");
    let of = "from generate_series(1, 20000) g";
    done(
        &mut c,
        &format!("insert into other select g, repeat('x', 500) {of}"),
    );
    assert_eq!(number(&mut c, "pg_total_relation_size('t')"), 0);
    done(
        &mut c,
        &format!("insert into t select g, g, repeat('y', 100) {of}"),
    );

    let near = |n: i64, each: i64| (20_000 * each..20_000 * (each + 60)).contains(&n);
    let rows = number(&mut c, "pg_table_size('t')");
    assert!(near(rows, 100), "{rows}");
    assert_eq!(number(&mut c, "pg_relation_size('t')"), rows);
    let by_number = number(&mut c, "pg_relation_size('t_v')");
    assert!(near(by_number, 16), "{by_number}");
    let by_text = number(&mut c, "pg_table_size('t_s')");
    assert!(near(by_text, 116), "{by_text}");
    assert_eq!(number(&mut c, "pg_total_relation_size('t_s')"), by_text);
    // The rows themselves are in the order of the key.
    assert_eq!(number(&mut c, "pg_relation_size('t_pkey')"), 0);

    let is = |n: i64, sum: i64| (n - sum).abs() <= sum / 5;
    let all = number(&mut c, "pg_indexes_size('t')");
    assert!(is(all, by_number + by_text), "{all}");
    let total = number(&mut c, "pg_total_relation_size('t')");
    assert!(is(total, rows + all), "{total}");
    let other = number(&mut c, "pg_total_relation_size('other')");
    let whole = number(&mut c, "pg_database_size('o')");
    assert!(is(whole, total + other), "{whole}");
    // Each of many at once, and a null among them.
    let sum = "sum(pg_table_size(r)) from (values ('t'::regclass), (null), ('other')) v(r)";
    assert!(is(number(&mut c, sum), rows + other));

    // The same once they lie elsewhere.
    done(&mut c, "truncate t");
    for sql in [
        "pg_relation_size('t_v')",
        "pg_indexes_size('t')",
        "pg_table_size('t')",
    ] {
        assert_eq!(number(&mut c, sql), 0, "{sql}");
    }
    done(
        &mut c,
        &format!("insert into t select g, g, repeat('y', 100) {of}"),
    );
    assert!(is(number(&mut c, "pg_table_size('t')"), rows));
    assert!(is(number(&mut c, "pg_relation_size('t_v')"), by_number));
    assert!(is(number(&mut c, "pg_indexes_size('t')"), all));
}

#[test]
fn a_thousand_tables_are_told_in_one_statement() {
    let server = start(Settings::default());
    let mut c = Client::login(&server.addr, &[("database", "o")]).unwrap();
    let table = |n| {
        format!(
            "create table t{n} (id int primary key, s text); insert into t{n} values (1, repeat('x', {n}));"
        )
    };
    let all: String = (1..=1000).map(table).collect();
    done(&mut c, &format!("begin; {all} commit"));
    let sizes = "from (select relname, pg_table_size(oid) s from pg_class where relkind = 'r' and relname like 't%') c";
    let count = number(&mut c, &format!("count(*) {sizes}"));
    assert_eq!(count, 1000);
    // Each its own: a table's key and its header, and as many letters as its number says.
    let wrong = "s not between substr(relname, 2)::int and substr(relname, 2)::int + 60";
    assert_eq!(
        number(&mut c, &format!("count(*) {sizes} where {wrong}")),
        0
    );
}
