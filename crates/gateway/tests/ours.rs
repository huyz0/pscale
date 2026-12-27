//! What the recorded sessions of Postgres cannot say: comments on this database, whose name differs, and
//! settings of an extension or that are refused.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use client::Client;
use pscale_gateway::Settings;
use server::start;

/// The rows of `sql`, or its error's line.
fn rows(c: &mut Client, sql: &str) -> Vec<String> {
    let all = c.query(sql);
    let of = |l: &String| {
        let row = l.strip_prefix("row ").map(str::to_string);
        row.or_else(|| l.starts_with("error").then(|| l.clone()))
    };
    all.iter().filter_map(of).collect()
}

#[test]
fn a_database_has_one_comment() {
    let server = start(Settings::default());
    let mut c = Client::login(&server.addr, &[("database", "o")]).unwrap();
    let shared = "select classoid::regclass, objoid = d.oid, description from pg_shdescription, pg_database d \
                  where d.datname = current_database()";
    let own = "select count(*) from pg_description where description in ('one', 'two')";
    let said = "select shobj_description(oid, 'pg_database') from pg_database where datname = 'o'";
    assert_eq!(rows(&mut c, shared), Vec::<String>::new());
    for (on, want) in [("'one'", "one"), ("'two'", "two")] {
        assert_eq!(
            rows(&mut c, &format!("comment on database o is {on}")),
            Vec::<String>::new()
        );
        assert_eq!(rows(&mut c, said), [want]);
        assert_eq!(rows(&mut c, shared), [format!("pg_database | t | {want}")]);
        assert_eq!(rows(&mut c, own), ["0"]);
    }
    rows(&mut c, "comment on table nosuch is 'x'");
    rows(&mut c, "create table t (a int)");
    rows(&mut c, "comment on table t is 'one'");
    assert_eq!(rows(&mut c, own), ["1"]);
    assert_eq!(rows(&mut c, shared), ["pg_database | t | two"]);
    let gone = format!("{shared} and objoid = 0");
    assert_eq!(rows(&mut c, &gone), Vec::<String>::new());
    let other = rows(&mut c, "comment on database nosuch is 'x'");
    assert!(other[0].contains("0A000"), "{other:?}");
    assert_eq!(
        rows(&mut c, "comment on database o is null"),
        Vec::<String>::new()
    );
    assert_eq!(rows(&mut c, shared), Vec::<String>::new());
}

#[test]
fn settings_of_an_extension_have_a_kind_and_bounds() {
    let server = start(Settings::default());
    let mut c = Client::login(&server.addr, &[("database", "o")]).unwrap();
    let all = rows(
        &mut c,
        "select name, vartype, enumvals, min_val, max_val from pg_settings where name like '%.%' order by name",
    );
    // As pgvector defines them, and pscale's own.
    let want = [
        "hnsw.ef_search | integer | null | 1 | 1000",
        "hnsw.iterative_scan | enum | {off,relaxed_order,strict_order} | null | null",
        "hnsw.max_scan_tuples | integer | null | 1 | 2147483647",
        "hnsw.scan_mem_multiplier | real | null | 1 | 1000",
        "ivfflat.iterative_scan | enum | {off,relaxed_order} | null | null",
        "ivfflat.max_probes | integer | null | 1 | 32768",
        "ivfflat.probes | integer | null | 1 | 32768",
        "pscale.auto_index | enum | {off,suggest} | null | null",
        "pscale.fragments | bool | null | null | null",
        "pscale.plan_feedback | bool | null | null | null",
        "pscale.share_plans | bool | null | null | null",
    ];
    assert_eq!(all, want);
}

#[test]
fn a_time_that_nobody_watches_is_refused() {
    let server = start(Settings::default());
    let mut c = Client::login(&server.addr, &[("database", "o")]).unwrap();
    for name in [
        "idle_in_transaction_session_timeout",
        "idle_session_timeout",
        "transaction_timeout",
    ] {
        for of in ["1", "5000"] {
            let answer = c.query(&format!("set {name} = {of}"));
            assert!(answer[0].contains("0A000"), "{name}: {answer:?}");
        }
        assert_eq!(c.query(&format!("set {name} = 0"))[0], "done SET");
    }
}
