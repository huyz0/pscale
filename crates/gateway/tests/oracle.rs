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
#[path = "support/steady.rs"]
mod steady;

use oracle::{dir, scripts};

impl steady::Served for server::Running {}

#[test]
fn sessions_answer_as_postgres_does() {
    // All at once: they mostly wait for sleeps and locks.
    let of = oracle::Of {
        at_once: 64,
        ..Default::default()
    };
    oracle::all_answer_as_recorded(&of, || {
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
            // An EXPLAIN (VERBOSE) says it where pg_stat_statements is loaded.
            "alter database o set compute_query_id = off",
        ] {
            let a = admin.query(sql);
            assert!(!a.iter().any(|l| l.starts_with("error")), "{a:?}");
        }
        // An extension's types have other OIDs in every database: the scripts name pscale's.
        let mut oids = Vec::new();
        if matches!(&*name, "indexes" | "vectors") {
            let mut o = client::Client::login(&addr, &[("database", "o")]).unwrap();
            let made = o.query("create extension vector");
            assert!(!made.iter().any(|l| l.starts_with("error")), "{made:?}");
            for (ty, own) in [("vector", "9000"), ("vector[]", "9001")] {
                let a = o.query(&format!("select '{ty}'::regtype::oid"));
                let oid = a.iter().find_map(|l| l.strip_prefix("row "));
                let oid: u32 = oid.expect("an OID").trim().parse().unwrap();
                let hex = |oid: u32| format!("{oid:08x}");
                oids.push((oid.to_string(), own.to_string()));
                oids.push((hex(oid), hex(own.parse().unwrap())));
            }
        }
        if name == "ranked" {
            let set = admin.query("show shared_preload_libraries").join(" ");
            assert!(
                set.contains("pg_textsearch"),
                "needs pg_textsearch: PSCALE_ORACLE_ONLY=ranked records it alone"
            );
        }
        let theirs = oids.iter().fold(text, |t, (oid, own)| t.replace(own, oid));
        let got = script::transcript(&script::run(&addr, &[], &theirs, &[]));
        let got = oids.iter().fold(got, |t, (oid, own)| t.replace(oid, own));
        std::fs::write(dir().join(format!("{name}.out")), client::numbered(&got)).unwrap();
    }
    admin.query("drop database if exists o with (force)");
}

type Leaders = &'static [(u64, u64, u64)];

/// A server whose groups are led so at the first look, and so from then on.
struct Led(std::cell::Cell<Leaders>, Leaders);

impl steady::Served for Led {
    fn led(&self) -> Vec<(u64, u64, u64)> {
        self.0.replace(self.1).to_vec()
    }
}

/// How often sessions run that answer `lines`, one a run and the last from then on, at servers whose groups are led
/// by `leaders` before and after; and whether they are said to be wrong.
fn runs(lines: &[&str], leaders: [Leaders; 2]) -> (usize, bool) {
    let ran = std::cell::Cell::new(0);
    let sessions = |_: &str| {
        let line = lines[ran.replace(ran.get() + 1).min(lines.len() - 1)];
        steady::Ran {
            of: (),
            wrong: line.into(),
            left: steady::is_left(line),
        }
    };
    let start = || {
        (
            String::new(),
            Led(std::cell::Cell::new(leaders[0]), leaders[1]),
        )
    };
    let ((), wrong) = steady::run("some", start, sessions);
    (ran.get(), !wrong.is_empty())
}

#[test]
fn only_a_change_of_leader_that_an_answer_tells_of_has_sessions_run_once_more() {
    let moved = pscale_wire::moved();
    let moved = format!("error | S ERROR | C 40001 | M {} | H again", moved.message);
    let part = pscale_store::StoreError::from(pscale_txn::TxnError::NoSuchTxn);
    let part = format!("error | S ERROR | C 40001 | M {part}");
    let unknown = "error | S ERROR | C 08007 | M the group stopped leading";
    let other = "error | S ERROR | C 40001 | M could not serialize access due to concurrent update";
    let was: Leaders = &[(1, 1, 4), (2, 2, 7)];
    let changed: [Leaders; 2] = [was, &[(1, 1, 4), (2, 3, 8)]];
    assert_eq!(runs(&[""], changed), (1, false));
    for left in [&*moved, &part, unknown] {
        assert_eq!(runs(&[left, ""], changed), (2, false));
        assert_eq!(runs(&[left, left, ""], changed), (3, false));
        // The same node may lead again.
        assert_eq!(
            runs(&[left, ""], [was, &[(1, 1, 5), (2, 2, 7)]]),
            (2, false)
        );
        // Not without end.
        assert_eq!(runs(&[left], changed), (3, true));
        // What is wrong in the second run counts.
        assert_eq!(runs(&[left, "row 2"], changed), (2, true));
        // Nor do they run again if all is as before, a group has no leader any more, even beside one that has another, or
        // one had none before.
        let not: [[Leaders; 2]; 4] = [
            [was, was],
            [was, &[(1, 1, 4)]],
            [was, &[(1, 3, 5)]],
            [&[(1, 1, 4)], was],
        ];
        for leaders in not {
            assert_eq!(runs(&[left, ""], leaders), (1, true));
        }
    }
    for wrong in ["row 1", other] {
        assert_eq!(runs(&[wrong, ""], changed), (1, true));
    }
}
