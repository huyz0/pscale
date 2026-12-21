//! Runs SQL on a real Postgres 17 through `psql`, the oracle's only
//! dependency: no driver, no crypto crate.

use std::io::Write;
use std::process::{Command, Stdio};

/// The connection string in `PSCALE_PG17` (for example
/// `host=/tmp port=5417 user=pg dbname=postgres`), or `None` to skip.
pub fn conninfo() -> Option<String> {
    std::env::var("PSCALE_PG17").ok().filter(|s| !s.is_empty())
}

/// Runs a script in one session; returns stdout, unaligned, tuples only,
/// nulls shown as `\N`.
pub fn run(conn: &str, script: &str) -> String {
    let psql = std::env::var("PSCALE_PSQL").unwrap_or_else(|_| "psql".into());
    let mut child = Command::new(psql)
        .args([
            "-X",
            "-q",
            "-A",
            "-t",
            "-v",
            "ON_ERROR_STOP=1",
            "-P",
            "null=\\N",
            "-d",
            conn,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("psql runs");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("script written");
    let out = child.wait_with_output().expect("psql finishes");
    assert!(
        out.status.success(),
        "psql failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf-8 output")
}

/// A function that runs one query and returns its rows as text, or one
/// `ERROR <sqlstate>` line, so a failing case does not end the session.
pub const RUNNER: &str = r#"
CREATE FUNCTION pg_temp.run(q text) RETURNS SETOF text LANGUAGE plpgsql AS $f$
DECLARE r text;
BEGIN
  BEGIN
    FOR r IN EXECUTE q LOOP RETURN NEXT coalesce(r, '\N'); END LOOP;
  EXCEPTION WHEN others THEN RETURN NEXT 'ERROR ' || SQLSTATE;
  END;
END $f$;
"#;

/// Quotes a string as a SQL literal.
pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}
