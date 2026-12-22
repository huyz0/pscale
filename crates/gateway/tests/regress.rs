//! Postgres's own regression files over the wire (`src/test/regress/sql/`, copied unchanged). Each
//! statement answers as the Postgres 17 it was recorded from (`scripts/server-oracle.sh
//! --record`), or is refused with `0A000`, or depends on one that was. Any other difference is
//! listed with its reason in `known.tsv`, and the statements that match may only become more
//! (`floors.tsv`).

#[path = "support/client.rs"]
mod client;
#[path = "regress/names.rs"]
mod names;
#[path = "support/server.rs"]
mod server;
#[path = "regress/split.rs"]
mod split;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;

use client::Client;
use names::{targets, words};
use split::split;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/regress")
}

/// The files the executor's harness has already.
fn shared() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../exec/tests/regress/pg17")
}

/// The files run, by name: all, or the one `PSCALE_ORACLE_ONLY` names, whose refused statements
/// are then printed too.
fn files() -> Vec<(String, String)> {
    let only = std::env::var("PSCALE_ORACLE_ONLY").ok();
    let mut all: Vec<(String, String)> = [dir().join("pg17"), shared()]
        .iter()
        .flat_map(|d| std::fs::read_dir(d).unwrap())
        .map(|f| f.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "sql"))
        .map(|p| {
            let name = p.file_stem().unwrap().to_str().unwrap().to_string();
            (name, std::fs::read_to_string(&p).unwrap())
        })
        .filter(|(n, _)| n != "test_setup" && only.as_ref().is_none_or(|o| n == o))
        .collect();
    all.sort();
    all
}

/// Whether the rows of `sql` come in an order it asks for.
fn is_ordered(sql: &str) -> bool {
    words(sql)
        .windows(2)
        .any(|w| w[0] == "order" && w[1] == "by")
}

/// An answer as it is compared: rows without an order sorted, one that is long cut to its
/// beginning, its length and a hash of all of it.
fn normal(sql: &str, answer: &[String]) -> Vec<String> {
    let mut answer: Vec<String> = answer.iter().map(|l| l.replace('\n', "\\n")).collect();
    if !is_ordered(sql) {
        for rows in answer.chunk_by_mut(|a, b| a.starts_with("row ") && b.starts_with("row ")) {
            rows.sort();
        }
    }
    const SHOWN: usize = 12;
    if answer.len() > 2 * SHOWN {
        // FNV-1a.
        let hash = answer.iter().flat_map(|l| l.bytes().chain(*b"\n"));
        let hash = hash.fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
        let more = answer.len() - SHOWN;
        let last = answer.last().cloned();
        answer.truncate(SHOWN);
        answer.push(format!("... {more} more lines, {hash:016x}"));
        answer.extend(last);
    }
    answer
}

/// `COPY table FROM :'filename'` as an insert of the rows of `file`.
fn load(sql: &str, file: &str) -> Option<String> {
    let table = words(sql).get(1)?.clone();
    if !sql.contains(":'filename'") || !sql.to_lowercase().starts_with("copy") {
        return None;
    }
    let data = std::fs::read_to_string(shared().join("data").join(file)).ok()?;
    let row = |l: &str| {
        let one = |v: &str| match v {
            "\\N" => "null".to_string(),
            v => format!("'{}'", v.replace('\'', "''")),
        };
        format!("({})", l.split('\t').map(one).collect::<Vec<_>>().join(","))
    };
    let rows: Vec<String> = data.lines().map(row).collect();
    Some(format!("insert into {table} values {}", rows.join(",")))
}

/// Runs the statements of `text`; a psql command answers nothing.
fn run(c: &mut Client, text: &str) -> Vec<(String, Vec<String>)> {
    let mut file = String::new();
    let mut out = Vec::new();
    for sql in split(text) {
        if sql.starts_with('\\') {
            if let Some((_, f)) = sql.rsplit_once("/data/") {
                file = f.trim_end_matches('\'').to_string();
            }
            continue;
        }
        let answer = c.query(load(&sql, &file).as_ref().unwrap_or(&sql));
        let answer = normal(&sql, &answer);
        out.push((sql, answer));
    }
    out
}

/// The statements of `setup.sql` for the tables that `text` reads.
fn setup(text: &str) -> String {
    let used: BTreeSet<String> = words(text).into_iter().collect();
    let all = std::fs::read_to_string(dir().join("setup.sql")).unwrap();
    let needed = |s: &String| {
        let of = targets(s);
        // `onek2` and `tenk2` are filled from the first.
        let twice = |t: &String| used.contains(&format!("{t}2"));
        s.starts_with('\\') || of.iter().any(|t| used.contains(t) || twice(t))
    };
    split(&all)
        .into_iter()
        .filter(needed)
        .map(|s| {
            if s.starts_with('\\') {
                s + "\n"
            } else {
                s + ";\n"
            }
        })
        .collect()
}

fn login(addr: &str) -> Client {
    Client::login(addr, &[("database", "o"), ("TimeZone", "UTC")]).unwrap()
}

fn is_error(a: &[String]) -> bool {
    a.iter().any(|l| l.starts_with("error"))
}

fn is_refused(a: &[String]) -> bool {
    a.iter()
        .any(|l| l.starts_with("error") && l.contains("| C 0A000"))
}

/// How a file's statements answered.
#[derive(Default)]
struct Counts {
    matched: usize,
    refused: usize,
    depends: usize,
    known: usize,
}

/// Follows what a refused statement leaves different.
#[derive(Default)]
struct Trail {
    /// What answers otherwise from now on, because its definition or its rows differ.
    names: BTreeSet<String>,
    /// What the open transaction wrote.
    open: BTreeSet<String>,
    /// A block failed or did not on one side only.
    apart: bool,
}

impl Trail {
    /// Whether `sql` depends on what was refused before it, given both answers.
    fn depends(&self, sql: &str) -> bool {
        self.apart || words(sql).iter().any(|w| self.names.contains(w))
    }

    fn follow(&mut self, sql: &str, ours: &[String], theirs: &[String], differs: bool) {
        let of = targets(sql);
        if differs {
            self.names.extend(of.iter().cloned());
        }
        self.open.extend(of);
        let (a, b) = (ours.last(), theirs.last());
        if a != b {
            self.apart = true;
        } else if self.apart && a.is_some_and(|l| l == "ready I") {
            // The block is over: one side has what it wrote.
            self.names.append(&mut self.open);
            self.apart = false;
        }
        if a.is_some_and(|l| l == "ready I") {
            self.open.clear();
        }
    }
}

fn recorded(name: &str) -> Vec<(String, Vec<String>)> {
    let path = dir().join(format!("out/{name}.out"));
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|_| panic!("{name} was never recorded: scripts/server-oracle.sh"));
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for l in text.lines() {
        match (l.strip_prefix("> "), out.last_mut()) {
            (Some(at), _) => out.push((at.into(), Vec::new())),
            (None, Some((_, answer))) => answer.push(l.into()),
            (None, None) => {}
        }
    }
    out
}

/// A two-column table: `name<TAB>value`, `#` comments.
fn table(file: &str) -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(dir().join(file)).unwrap();
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('\t'))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Prints a line for a run with `--nocapture`.
fn show(line: &str) {
    use std::io::Write as _;
    let _ = writeln!(std::io::stdout(), "{line}");
}

/// Runs one file and tells what is wrong with its answers.
fn check(name: &str, text: &str, known: &BTreeMap<String, String>) -> (Counts, String) {
    let theirs = recorded(name);
    let server = server::start(pscale_gateway::Settings::default());
    let mut c = login(&server.addr);
    let (mut counts, mut wrong) = (Counts::default(), String::new());
    let mut trail = Trail::default();
    for (sql, answer) in run(&mut c, &setup(text)) {
        let expected = !is_error(&answer) || is_refused(&answer) || trail.depends(&sql);
        assert!(expected, "{sql}: {answer:?}");
        if is_refused(&answer) {
            trail.names.extend(targets(&sql));
        }
    }
    let ours = run(&mut c, text);
    assert_eq!(ours.len(), theirs.len(), "{name}.out is stale");
    for (i, ((sql, ours), (_, theirs))) in ours.iter().zip(&theirs).enumerate() {
        let id = format!("{name}:{i}");
        let same = ours == theirs;
        if same {
            counts.matched += 1;
            if known.contains_key(&id) {
                let _ = writeln!(wrong, "{id} matches now: drop its row of known.tsv");
            }
        } else if is_refused(ours) {
            if std::env::var("PSCALE_ORACLE_ONLY").is_ok() {
                show(&format!("{id} refused: {sql} {ours:?}"));
            }
            counts.refused += 1;
        } else if trail.depends(sql) {
            if std::env::var("PSCALE_ORACLE_ONLY").is_ok() {
                show(&format!("{id} depends: {sql} {ours:?} {theirs:?}"));
            }
            counts.depends += 1;
        } else if known.contains_key(&id) {
            counts.known += 1;
        } else {
            let _ = writeln!(wrong, "{id}: {sql}");
            for (who, answer) in [("ours", ours), ("theirs", theirs)] {
                answer.iter().for_each(|l| {
                    let _ = writeln!(wrong, "  {who:6} {l}");
                });
            }
        }
        trail.follow(sql, ours, theirs, !same);
    }
    (counts, wrong)
}

#[test]
fn the_files_answer_as_postgres_does() {
    let (known, floors) = (table("known.tsv"), table("floors.tsv"));
    let mut wrong = String::new();
    // A few at a time: each has its own server.
    for some in files().chunks(4) {
        let run = |(name, text): &(String, String)| {
            let (name, text, known) = (name.clone(), text.clone(), known.clone());
            std::thread::spawn(move || (check(&name, &text, &known), name))
        };
        let running: Vec<_> = some.iter().map(run).collect();
        for r in running {
            let ((n, w), name) = r.join().unwrap();
            wrong += &w;
            let floor = floors.get(&name).map_or("0\t0", |f| f);
            let is = format!("{}\t{}", n.matched, n.depends);
            show(&format!(
                "{name}\t{} matched, {} refused, {} depend on those, {} listed",
                n.matched, n.refused, n.depends, n.known
            ));
            if is != floor {
                let _ = writeln!(wrong, "{name}: {is} match and depend, floors.tsv: {floor}");
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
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
        for (sql, a) in run(&mut c, &setup(&text)) {
            assert!(!is_error(&a), "{sql}: {a:?}");
        }
        let mut out = String::new();
        for (i, (sql, answer)) in run(&mut c, &text).iter().enumerate() {
            let first = sql.lines().next().unwrap_or_default();
            let _ = writeln!(out, "> {i} {first}");
            answer.iter().for_each(|l| out += &format!("{l}\n"));
        }
        std::fs::write(dir().join(format!("out/{name}.out")), out).unwrap();
    }
    admin.query("drop database if exists o with (force)");
}
