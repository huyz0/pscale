//! Sessions against Postgres 17: every script of `tests/oracle/` answers message for message as
//! the server it was recorded from (`scripts/server-oracle.sh --record`), but for the steps
//! listed with their reason in `differences.toml`.

#[path = "support/client.rs"]
mod client;
#[path = "support/oracle.rs"]
mod oracle;
#[path = "support/script.rs"]
mod script;
#[path = "support/server.rs"]
mod server;

use oracle::{dir, scripts};

#[test]
fn sessions_answer_as_postgres_does() {
    // All at once: they mostly wait for sleeps and locks.
    oracle::all_answer_as_recorded(64, None, || {
        let server = server::start(pscale_gateway::Settings::default());
        (server.addr.clone(), server)
    });
}

/// Records every transcript from the Postgres 17 at `PSCALE_PG_ADDR`.
#[test]
#[ignore = "needs a Postgres 17: scripts/server-oracle.sh --record"]
fn record() {
    let addr = std::env::var("PSCALE_PG_ADDR").expect("PSCALE_PG_ADDR");
    let mut admin = client::Client::login(&addr, &[("database", "postgres")]).unwrap();
    let version = admin.query("show server_version").join(" ");
    assert!(version.contains("row 17."), "{version}");
    for (name, text) in scripts() {
        for sql in [
            "drop database if exists o with (force)",
            "create database o template template0 encoding 'UTF8' locale 'C'",
        ] {
            let a = admin.query(sql);
            assert!(!a.iter().any(|l| l.starts_with("error")), "{a:?}");
        }
        let got = script::transcript(&script::run(&addr, &text, &[]));
        std::fs::write(dir().join(format!("{name}.out")), got).unwrap();
    }
    admin.query("drop database if exists o with (force)");
}
