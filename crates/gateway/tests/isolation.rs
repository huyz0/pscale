//! Postgres's own isolation specs over the wire (`src/test/isolation/specs/`, copied unchanged):
//! every permutation answers, and waits, as the Postgres 17 it was recorded from
//! (`scripts/server-oracle.sh --record`). `isolation/README.md` lists the specs not run and the
//! feature each needs.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;
#[path = "support/spec.rs"]
mod spec;
#[path = "support/specs.rs"]
mod specs;
#[path = "support/steady.rs"]
mod steady;

use client::Client;
use specs::{dir, specs};

impl steady::Served for server::Running {}

#[test]
fn the_specs_answer_as_postgres_does() {
    specs::all_answer_as_recorded(None, || {
        let server = server::start(pscale_gateway::Settings::default());
        (server.addr.clone(), server)
    });
}

/// Records every spec from the Postgres 17 at `PSCALE_PG_ADDR`.
#[test]
#[ignore = "needs a Postgres 17: scripts/server-oracle.sh --record"]
fn record() {
    let addr = std::env::var("PSCALE_PG_ADDR").expect("PSCALE_PG_ADDR");
    let mut admin = Client::login(&addr, &[("database", "postgres")]).unwrap();
    std::fs::create_dir_all(dir().join("out")).unwrap();
    for (name, spec) in specs() {
        for sql in [
            "drop database if exists o with (force)",
            "create database o template template0 encoding 'UTF8' locale 'C'",
        ] {
            let a = admin.query(sql);
            assert!(!a.iter().any(|l| l.starts_with("error")), "{a:?}");
        }
        let lines = spec::run(&addr, &spec, None);
        std::fs::write(
            dir().join(format!("out/{name}.out")),
            lines.join("\n") + "\n",
        )
        .unwrap();
    }
    admin.query("drop database if exists o with (force)");
}

/// Which specs of `PSCALE_SPECS` this server refuses a statement of, and which.
#[test]
#[ignore = "sorts the specs of a Postgres source tree"]
fn sort() {
    use std::io::Write as _;
    for (name, spec) in specs() {
        let server = server::start(pscale_gateway::Settings::default());
        let r = std::panic::catch_unwind(|| spec::run(&server.addr, &spec, None));
        let first = r.map(|ours| {
            let refused = ours.iter().find(|l| l.contains("| C 0A000"));
            refused.cloned().unwrap_or("runs".into())
        });
        let first = first.unwrap_or("panics".into());
        writeln!(std::io::stdout(), "{name}\t{first}").unwrap();
    }
}
