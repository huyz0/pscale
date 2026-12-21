//! Runs SQL on a real Postgres 17 through `psql`, the oracle's only
//! dependency: no driver, no crypto crate.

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
    // The script goes in a file: written to psql's stdin, a large output
    // can fill its pipe before the script is read, and both sides wait.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let file = std::env::temp_dir().join(format!("pscale-oracle-{}-{n}.sql", std::process::id()));
    std::fs::write(&file, script).expect("script written");
    let child = Command::new(psql)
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
            "-f",
        ])
        .arg(&file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("psql runs");
    let out = child.wait_with_output().expect("psql finishes");
    let _ = std::fs::remove_file(&file);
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
