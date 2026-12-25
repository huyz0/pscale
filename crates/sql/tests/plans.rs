//! The plans that statements get, as `EXPLAIN` prints them, against `plans/*.txt`: what a plan reads,
//! in which order, how many rows are expected of each part, and which columns go up. They are the
//! planner's own, not Postgres's: `PSCALE_RECORD=1` writes them again, and the change is reviewed.

use std::fmt::Write as _;
use std::path::Path;

use pscale_exec::scalar::Style;
use pscale_sql::explain::{Options, Ran, Shown};
use pscale_sql::plan::PlanSettings;
use pscale_sql::{Catalog, MemCatalog, Settings, TableDef};

/// The tables, and how many rows each has.
fn catalog() -> MemCatalog {
    let mut c = MemCatalog::new();
    let ddl = "create table t (a int primary key, b int, c text);
        create index t_b on t (b);
        create table u (x int, y text, z int);
        create index u_x on u (x);
        create table few (k int not null, v int);
        create table many (k int not null, v int)";
    c.apply_ddl(ddl).expect("ddl");
    for (name, rows) in [("t", 1000.0), ("u", 200.0), ("few", 3.0), ("many", 1e6)] {
        let table = c.table("public", name).expect("a table");
        let rows = Some(rows);
        c.put(TableDef {
            rows,
            ..(*table).clone()
        });
    }
    c
}

fn plan(c: &MemCatalog, sql: &str) -> Vec<String> {
    let options = Options {
        verbose: true,
        ..Options::default()
    };
    let settings = (Settings::default(), PlanSettings::default());
    let shown = Shown::new(c, &settings.0, &settings.1, sql, None);
    let lines = shown.and_then(|s| s.lines(&options, &Style::default(), &Ran::default()));
    lines.unwrap_or_else(|e| vec![format!("ERROR {}: {}", e.code.as_str(), e.message)])
}

/// Each statement stands on a line of its own, its plan below it, behind two spaces.
#[test]
fn statements_get_the_plans_they_had() {
    let c = catalog();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plans");
    let record = std::env::var_os("PSCALE_RECORD").is_some();
    let (mut seen, mut wrong) = (0, String::new());
    for file in std::fs::read_dir(dir).expect("tests/plans") {
        let path = file.expect("a file").path();
        let text = std::fs::read_to_string(&path).expect("text");
        let mut out = String::new();
        let mut lines = text.lines().peekable();
        while let Some(line) = lines.next() {
            let _ = writeln!(out, "{line}");
            let mut theirs = Vec::new();
            while let Some(l) = lines.next_if(|l| l.starts_with("  ")) {
                theirs.push(&l[2..]);
            }
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let ours = plan(&c, line);
            seen += 1;
            ours.iter().for_each(|l| out += &format!("  {l}\n"));
            if ours != theirs {
                let _ = writeln!(wrong, "{line}\nnow:\n{}\n", ours.join("\n"));
            }
        }
        if record {
            std::fs::write(&path, out).expect("written");
        }
    }
    assert!(seen > 0, "no statements");
    assert!(
        record || wrong.is_empty(),
        "other plans than before:\n{wrong}"
    );
}
