//! Postgres's own regression files over the wire (`src/test/regress/sql/`, copied unchanged). Each
//! statement answers as the Postgres 17 it was recorded from (`scripts/server-oracle.sh
//! --record`), or is refused with `0A000`, or depends on one that was. Any other difference is
//! listed with its reason in `known.tsv`, and the statements that match may only become more
//! (`floors.tsv`).

#[path = "support/client.rs"]
mod client;
#[path = "support/regress.rs"]
mod files;
#[path = "regress/names.rs"]
mod names;
#[path = "support/server.rs"]
mod server;
#[path = "regress/split.rs"]
mod split;
#[path = "support/steady.rs"]
mod steady;

use std::fmt::Write as _;

use client::Client;
use files::{dir, files, is_error, login, run, setup};

impl steady::Served for server::Running {}

#[test]
fn the_files_answer_as_postgres_does() {
    files::all_answer_as_recorded(&[], &[], || {
        let server = server::start(pscale_gateway::Settings::default());
        (server.addr.clone(), server)
    });
}

/// Records every answer from the Postgres 17 at `PSCALE_PG_ADDR`.
#[test]
#[ignore = "needs a Postgres 17: scripts/server-oracle.sh --record"]
fn record() {
    let addr = std::env::var("PSCALE_PG_ADDR").expect("PSCALE_PG_ADDR");
    let mut admin = Client::login(&addr, &[("database", "postgres")]).unwrap();
    std::fs::create_dir_all(dir().join("out")).unwrap();
    for (name, text) in files() {
        for sql in [
            "drop database if exists o with (force)",
            "create database o template template0 encoding 'UTF8' locale 'C'",
        ] {
            let a = admin.query(sql);
            assert!(!is_error(&a), "{a:?}");
        }
        let mut c = login(&addr);
        // As `test_setup.sql` does, for the files that go on as another user.
        assert!(!is_error(&c.query("grant all on schema public to public")));
        for (sql, a) in run(&mut c, &setup(&text)) {
            assert!(!is_error(&a), "{sql}: {a:?}");
        }
        // The type's OID there, for that it has in every database here.
        let mut oid = String::new();
        // pgvector's need the extension.
        if name.starts_with("pgvector_") {
            assert!(!is_error(&c.query("create extension vector")));
            let a = c.query("select 'vector'::regtype::oid");
            let row = a.iter().find_map(|l| l.strip_prefix("row "));
            oid = format!(":{}:", row.expect("an OID").trim());
        }
        let mut out = String::new();
        for (i, (sql, answer)) in run(&mut c, &text).iter().enumerate() {
            let first = sql.lines().next().unwrap_or_default();
            let _ = writeln!(out, "> {i} {first}");
            for l in answer {
                let l = match l.starts_with("columns ") && !oid.is_empty() {
                    true => l.replace(&oid, ":9000:"),
                    false => l.clone(),
                };
                out += &format!("{l}\n");
            }
        }
        std::fs::write(dir().join(format!("out/{name}.out")), out).unwrap();
    }
    admin.query("drop database if exists o with (force)");
}
