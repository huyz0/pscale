//! Sessions against Postgres 17: every script of `tests/oracle/` answers message for message as
//! the server it was recorded from (`scripts/server-oracle.sh --record`), but for the steps
//! listed with their reason in `differences.toml`.

#[path = "support/client.rs"]
mod client;
#[path = "support/script.rs"]
mod script;
#[path = "support/server.rs"]
mod server;

use std::fmt::Write as _;
use std::path::PathBuf;

use script::Step;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/oracle")
}

/// A step that answers otherwise than Postgres, on purpose.
struct Difference {
    file: String,
    line: String,
    ours: Vec<String>,
}

/// Reads `[[difference]]` rows: `file`, `line` and `why`, and `ours`, the answer's lines, all as
/// TOML's multi-line literal strings, in which nothing is escaped.
fn differences() -> Vec<Difference> {
    let text = std::fs::read_to_string(dir().join("differences.toml")).unwrap();
    let rows = text.split("[[difference]]\n").skip(1);
    rows.map(|row| {
        let field = |name: &str| {
            let (_, rest) = row.split_once(&format!("{name} = '''")).expect(name);
            rest.split_once("'''\n").expect(name).0
        };
        assert!(!field("why").is_empty());
        Difference {
            file: field("file").into(),
            line: field("line").into(),
            ours: field("ours").trim().lines().map(String::from).collect(),
        }
    })
    .collect()
}

fn scripts() -> Vec<(String, String)> {
    let only = std::env::var("PSCALE_ORACLE_ONLY").ok();
    let mut all: Vec<(String, String)> = std::fs::read_dir(dir())
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "txt"))
        .map(|p| {
            let name = p.file_stem().unwrap().to_str().unwrap().to_string();
            (name, std::fs::read_to_string(&p).unwrap())
        })
        .filter(|(n, _)| only.as_ref().is_none_or(|o| n == o))
        .collect();
    all.sort();
    all
}

/// A recorded transcript as steps.
fn recorded(text: &str) -> Vec<Step> {
    let mut out: Vec<Step> = Vec::new();
    for l in text.lines() {
        if let Some(more) = l.strip_prefix(">   ") {
            let line = &mut out.last_mut().unwrap().line;
            line.push('\n');
            line.push_str(more);
        } else if let Some(line) = l.strip_prefix("> ") {
            out.push(Step {
                line: line.into(),
                answer: Vec::new(),
            });
        } else {
            out.last_mut().unwrap().answer.push(l.into());
        }
    }
    out
}

/// Runs one script; returns which rows of `rows` it met, and what else differs.
fn check(name: &str, text: &str, rows: &[Difference]) -> (Vec<usize>, String) {
    let out = std::fs::read_to_string(dir().join(format!("{name}.out")));
    let theirs = recorded(&out.unwrap_or_else(|_| panic!("{name} was never recorded")));
    let lines: Vec<&String> = theirs.iter().map(|s| &s.line).collect();
    let steps = script::steps(text);
    assert!(
        lines == steps.iter().collect::<Vec<_>>(),
        "{name}.out is stale: run scripts/server-oracle.sh --record"
    );
    let server = server::start(pscale_gateway::Settings::default());
    let (mut used, mut wrong) = (Vec::new(), String::new());
    for (ours, theirs) in script::run(&server.addr, text, &theirs).iter().zip(&theirs) {
        if ours.answer == theirs.answer {
            continue;
        }
        let row = rows
            .iter()
            .position(|d| d.file == name && d.line == ours.line && d.ours == ours.answer);
        if let Some(i) = row {
            used.push(i);
            continue;
        }
        let _ = writeln!(wrong, "{name}: {}", ours.line);
        for (who, s) in [("ours", &ours.answer), ("theirs", &theirs.answer)] {
            s.iter().for_each(|l| {
                let _ = writeln!(wrong, "  {who:6} {l}");
            });
        }
    }
    (used, wrong)
}

#[test]
fn sessions_answer_as_postgres_does() {
    let rows = differences();
    let mut used = vec![false; rows.len()];
    let mut wrong = String::new();
    // At once: they mostly wait for sleeps and locks, and each has its own server.
    std::thread::scope(|s| {
        let rows = &rows;
        let running: Vec<_> = scripts()
            .into_iter()
            .map(|(name, text)| s.spawn(move || check(&name, &text, rows)))
            .collect();
        for r in running {
            let (met, w) = r.join().unwrap();
            met.into_iter().for_each(|i| used[i] = true);
            wrong += &w;
        }
    });
    if std::env::var("PSCALE_ORACLE_ONLY").is_err() {
        for (d, _) in rows.iter().zip(&used).filter(|(_, u)| !**u) {
            let _ = writeln!(
                wrong,
                "differences.toml: no such difference: {}: {}",
                d.file, d.line
            );
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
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
