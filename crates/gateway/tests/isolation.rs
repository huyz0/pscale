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

use std::fmt::Write as _;
use std::path::PathBuf;

use client::Client;
use spec::Spec;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/isolation")
}

fn specs() -> Vec<(String, Spec)> {
    let only = std::env::var("PSCALE_ORACLE_ONLY").ok();
    let from = std::env::var("PSCALE_SPECS").map_or_else(|_| dir().join("specs"), PathBuf::from);
    let mut all: Vec<(String, Spec)> = std::fs::read_dir(from)
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "spec"))
        .map(|p| {
            let name = p.file_stem().unwrap().to_str().unwrap().to_string();
            (name, std::fs::read_to_string(&p).unwrap())
        })
        .filter(|(n, _)| only.as_ref().is_none_or(|o| n == o))
        .map(|(n, text)| (n, Spec::parse(&text)))
        .collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all
}

/// Where the two first differ, with what leads there.
fn difference(name: &str, ours: &[String], theirs: &[String]) -> Option<String> {
    let at = (0..ours.len().max(theirs.len())).find(|i| ours.get(*i) != theirs.get(*i))?;
    let start = theirs[..at.min(theirs.len())]
        .iter()
        .rposition(|l| l.starts_with("permutation"));
    let mut out = format!("{name}:\n");
    for l in &theirs[start.unwrap_or(0)..at.min(theirs.len())] {
        let _ = writeln!(out, "         {l}");
    }
    for (who, lines) in [("ours", ours), ("theirs", theirs)] {
        for l in lines.iter().skip(at).take(4) {
            let _ = writeln!(out, "  {who:6} {l}");
        }
    }
    Some(out)
}

#[test]
fn the_specs_answer_as_postgres_does() {
    let mut wrong = String::new();
    for some in specs().chunks(4) {
        std::thread::scope(|scope| {
            let run = |(name, spec): &(String, Spec)| {
                let text = std::fs::read_to_string(dir().join(format!("out/{name}.out")));
                let text = text.unwrap_or_else(|_| panic!("{name} was never recorded"));
                let theirs: Vec<String> = text.lines().map(String::from).collect();
                let server = server::start(pscale_gateway::Settings::default());
                let ours = spec::run(&server.addr, spec, Some(&theirs));
                difference(name, &ours, &theirs)
            };
            let running: Vec<_> = some.iter().map(|s| scope.spawn(move || run(s))).collect();
            for r in running {
                wrong += &r.join().unwrap().unwrap_or_default();
            }
        });
    }
    assert!(wrong.is_empty(), "{wrong}");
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
