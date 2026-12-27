//! Runs the recorded scripts of the gateway's `tests/oracle` against a server of the caller's.
#![allow(dead_code)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::script::{self, Step};
use crate::steady::{self, Ran, Served, is_left};

pub fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../gateway/tests/oracle")
}

/// A step that answers otherwise than Postgres, on purpose.
struct Difference {
    file: String,
    line: String,
    /// Which step of the file, counted from 1; any with that line if the row names none.
    step: Option<usize>,
    ours: Vec<String>,
}

/// Reads `[[difference]]` rows: `file`, `line` and `why`, and `ours`, the answer's lines, all as
/// TOML's multi-line literal strings, in which nothing is escaped; and a number, `step`, if the
/// row has one.
fn differences(more: &[&Path]) -> Vec<Difference> {
    let read = |p: &Path| std::fs::read_to_string(p).unwrap();
    let text =
        read(&dir().join("differences.toml")) + &more.iter().map(|p| read(p)).collect::<String>();
    let rows = text.split("[[difference]]\n").skip(1);
    rows.map(|row| {
        let field = |name: &str| {
            let (_, rest) = row.split_once(&format!("{name} = '''")).expect(name);
            rest.split_once("'''\n").expect(name).0
        };
        assert!(!field("why").is_empty());
        let step = row.lines().find_map(|l| l.strip_prefix("step = "));
        Difference {
            file: field("file").into(),
            line: field("line").into(),
            step: step.map(|n| n.parse().unwrap()),
            ours: field("ours").trim().lines().map(String::from).collect(),
        }
    })
    .collect()
}

pub fn scripts() -> Vec<(String, String)> {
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

/// How a kind of server is tested.
#[derive(Default)]
pub struct Of<'a> {
    /// Servers at once.
    pub at_once: usize,
    /// Files of differences beside `differences.toml`.
    pub more: &'a [&'a Path],
    /// Scripts that are left out.
    pub without: &'a [&'a str],
    /// What every session says at its start.
    pub options: &'a [(&'a str, &'a str)],
    /// A plan that has a `Gather`, which Postgres's has not, is not compared.
    pub gathers: bool,
    /// Only the scripts that ask for plans.
    pub plans: bool,
}

/// Whether a plan has parts that run where their tables are, in any format: some are shown in hex.
fn gathers(answer: &[String]) -> bool {
    let shows = |l: &String| l.contains("Gather") || l.contains("476174686572");
    answer
        .first()
        .is_some_and(|l| l.starts_with("columns QUERY PLAN:"))
        && answer.iter().any(shows)
}

/// Runs one script at `addr`, for which rows of `rows` it meets, and what else differs.
fn check(addr: &str, (name, text): (&str, &str), rows: &[Difference], of: &Of) -> Ran<Vec<usize>> {
    let out = std::fs::read_to_string(dir().join(format!("{name}.out")));
    let theirs = recorded(&out.unwrap_or_else(|_| panic!("{name} was never recorded")));
    let lines: Vec<&String> = theirs.iter().map(|s| &s.line).collect();
    let steps = script::steps(text);
    assert!(
        lines == steps.iter().collect::<Vec<_>>(),
        "{name}.out is stale: run scripts/server-oracle.sh --record"
    );
    let mut out = Ran::<Vec<usize>>::default();
    let mut ran = script::run(addr, of.options, text, &theirs);
    let lines = ran.iter_mut().flat_map(|s| &mut s.answer);
    lines.for_each(|l| *l = super::client::numbered(l));
    for (n, (ours, theirs)) in (1..).zip(ran.iter().zip(&theirs)) {
        if ours.answer == theirs.answer || of.gathers && gathers(&ours.answer) {
            continue;
        }
        let row = rows.iter().position(|d| {
            let here = d.file == name && d.step.is_none_or(|s| s == n) && d.line == ours.line;
            here && d.ours == ours.answer
        });
        if let Some(i) = row {
            out.of.push(i);
            continue;
        }
        if out.wrong.is_empty() {
            out.left = ours.answer.iter().any(|l| is_left(l));
        }
        let _ = writeln!(out.wrong, "{name}, step {n}: {}", ours.line);
        for (who, s) in [("ours", &ours.answer), ("theirs", &theirs.answer)] {
            s.iter().for_each(|l| {
                let _ = writeln!(out.wrong, "  {who:6} {l}");
            });
        }
    }
    out
}

/// Runs every script, some at a time, each against a server that `start` makes for it, and fails if one
/// answers otherwise than recorded, but for what `differences.toml` lists.
pub fn all_answer_as_recorded<S: Served>(of: &Of, start: impl Fn() -> (String, S) + Sync) {
    let runs = |name: &str, text: &str| {
        !of.without.contains(&name) && (!of.plans || text.contains("explain"))
    };
    let mut rows = differences(of.more);
    let left_out: Vec<_> = scripts().into_iter().filter(|(n, t)| !runs(n, t)).collect();
    rows.retain(|d| !left_out.iter().any(|(n, _)| *n == d.file));
    let mut used = vec![false; rows.len()];
    let mut wrong = String::new();
    let left = std::sync::Mutex::new(scripts().into_iter().filter(|(n, text)| runs(n, text)));
    std::thread::scope(|s| {
        let work = || {
            let (mut met, mut wrong) = (Vec::new(), String::new());
            loop {
                let next = left.lock().unwrap().next();
                let Some((name, text)) = next else {
                    return (met, wrong);
                };
                let (m, w) =
                    steady::run(&name, &start, |addr| check(addr, (&name, &text), &rows, of));
                met.extend(m);
                wrong += &w;
            }
        };
        let running: Vec<_> = (0..of.at_once).map(|_| s.spawn(work)).collect();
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
