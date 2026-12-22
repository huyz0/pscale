//! psql against the binary (AC-90): each script of `tests/psql/` prints what it prints against
//! Postgres 17.12 (`scripts/server-oracle.sh --record`). Needs psql, version 14 or newer.

#[path = "support/running.rs"]
mod running;

use std::path::{Path, PathBuf};
use std::process::Command;

use running::{Running, directory};

fn scripts() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/psql");
    let files = std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path());
    let mut all: Vec<PathBuf> = files
        .filter(|p| p.extension().is_some_and(|e| e == "sql"))
        .collect();
    all.sort();
    assert!(!all.is_empty());
    all
}

/// All that psql prints while it runs `script`, statements echoed, errors in their place.
fn psql(address: &str, database: &str, script: &Path) -> String {
    let (host, port) = address.rsplit_once(':').unwrap();
    let out = Command::new("sh")
        .args(["-c", "exec psql -X -a -f \"$0\" 2>&1"])
        .arg(script.file_name().unwrap())
        .current_dir(script.parent().unwrap())
        .envs([("PGHOST", host), ("PGPORT", port), ("PGUSER", "postgres")])
        .envs([("PGDATABASE", database), ("PGPASSWORD", "secret")])
        .envs([("PGAPPNAME", "psql"), ("LC_ALL", "C.UTF-8")])
        .output()
        .unwrap();
    let printed = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success(), "{printed}");
    printed
}

#[test]
fn psql_prints_what_it_prints_against_postgres() {
    for script in scripts() {
        let data = directory("psql");
        let server = Running::start(&data);
        let ours = psql(&server.address, "postgres", &script);
        let theirs = std::fs::read_to_string(script.with_extension("out")).unwrap();
        drop(server);
        std::fs::remove_dir_all(&data).unwrap();
        for (n, (a, b)) in ours.lines().zip(theirs.lines()).enumerate() {
            assert_eq!(a, b, "{}, line {}", script.display(), n + 1);
        }
        assert_eq!(ours, theirs);
    }
}

/// Records every script from the Postgres 17 at `PSCALE_PG_ADDR`.
#[test]
#[ignore = "needs a Postgres 17: scripts/server-oracle.sh --record"]
fn record() {
    let addr = std::env::var("PSCALE_PG_ADDR").expect("PSCALE_PG_ADDR");
    for script in scripts() {
        let out = psql(&addr, "postgres", &script);
        std::fs::write(script.with_extension("out"), out).unwrap();
    }
}
