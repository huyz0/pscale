//! Runs the recorded isolation specs of the gateway's `tests/isolation` against servers of the
//! caller's.

use std::fmt::Write as _;
use std::path::PathBuf;

use crate::spec::{self, Spec};

pub fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../gateway/tests/isolation")
}

pub fn specs() -> Vec<(String, Spec)> {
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

/// What a permutation answers that differs: our first other line, and that with what leads there.
fn difference(ours: &[String], theirs: &[String]) -> Option<(String, String)> {
    let at = (0..ours.len().max(theirs.len())).find(|i| ours.get(*i) != theirs.get(*i))?;
    let mut out = String::new();
    for l in &theirs[..at.min(theirs.len())] {
        let _ = writeln!(out, "         {l}");
    }
    for (who, lines) in [("ours", ours), ("theirs", theirs)] {
        for l in lines.iter().skip(at).take(4) {
            let _ = writeln!(out, "  {who:6} {l}");
        }
    }
    Some((ours.get(at).cloned().unwrap_or_default(), out))
}

/// What a server may refuse that Postgres does not.
pub struct Refused {
    /// The error says so.
    pub says: &'static str,
    /// The specs that meet it, and how many of their permutations do.
    pub by: &'static [(&'static str, usize)],
}

/// Compares the runs permutation by permutation: how many meet `refused` first where they differ,
/// and what else does.
fn compare(ours: &[String], theirs: &[String], refused: Option<&Refused>) -> (usize, String) {
    let (mut met, mut wrong) = (0, String::new());
    let mut theirs = spec::permutations(theirs);
    for p in spec::permutations(ours) {
        let Some((first, all)) = difference(p, theirs.next().unwrap_or_default()) else {
            continue;
        };
        let excused = first.trim_start().starts_with("error")
            && refused.is_some_and(|r| first.contains(r.says));
        if excused {
            met += 1;
        } else {
            wrong += &all;
        }
    }
    if theirs.next().is_some() {
        wrong += "a permutation did not run\n";
    }
    (met, wrong)
}

/// Runs every spec, a few at a time, each against a server that `start` makes for it, and fails if
/// a permutation answers otherwise than recorded, but for those that `refused` counts.
pub fn all_answer_as_recorded<S>(
    refused: Option<&Refused>,
    start: impl Fn() -> (String, S) + Sync,
) {
    let mut wrong = String::new();
    for some in specs().chunks(4) {
        let run = |(name, spec): &(String, Spec)| {
            let text = std::fs::read_to_string(dir().join(format!("out/{name}.out")));
            let text = text.unwrap_or_else(|_| panic!("{name} was never recorded"));
            let theirs: Vec<String> = text.lines().map(String::from).collect();
            let (addr, _server) = start();
            let ours = spec::run(&addr, spec, Some(&theirs));
            let (met, mut wrong) = compare(&ours, &theirs, refused);
            let row = refused.and_then(|r| r.by.iter().find(|(n, _)| n == name));
            let counted = row.map_or(0, |(_, n)| *n);
            if met != counted {
                let _ = writeln!(wrong, "  refused in {met} permutations, not {counted}");
            }
            (name.clone(), wrong)
        };
        let run = &run;
        std::thread::scope(|scope| {
            let running: Vec<_> = some.iter().map(|s| scope.spawn(move || run(s))).collect();
            for r in running {
                let (name, all) = r.join().unwrap();
                if !all.is_empty() {
                    let _ = write!(wrong, "{name}:\n{all}");
                }
            }
        });
    }
    assert!(wrong.is_empty(), "{wrong}");
}
