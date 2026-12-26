//! Runs the recorded isolation specs of the gateway's `tests/isolation` against servers of the
//! caller's.

use std::fmt::Write as _;
use std::path::PathBuf;

use crate::spec::orders::Ran;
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

/// Where a permutation answers otherwise: the first other lines, with what leads there.
fn difference(ours: &[String], theirs: &[String]) -> Option<String> {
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
    Some(out)
}

/// The permutations that a server may answer otherwise than Postgres.
pub struct Excused {
    /// The specs that have some, and how many.
    pub by: &'static [(&'static str, usize)],
    /// Those that are not run.
    pub not: &'static [&'static str],
    /// Those that have so many at most, by how soon one part of the server hears of another.
    pub up_to: &'static [(&'static str, usize)],
    /// What is wrong with such an answer of the server at this address.
    pub check: fn(&str, &Spec, &Ran<'_>) -> Result<(), String>,
}

/// Compares the runs permutation by permutation: which differ, and how.
fn compare(ours: &[String], theirs: &[String]) -> (Vec<(usize, String)>, String) {
    let mut theirs = spec::permutations(theirs);
    let ours = spec::permutations(ours).enumerate();
    let differ = ours
        .filter_map(|(i, p)| Some((i, difference(p, theirs.next().unwrap_or_default())?)))
        .collect();
    let all_ran = theirs.next().is_none();
    let wrong = if all_ran {
        ""
    } else {
        "a permutation did not run\n"
    };
    (differ, wrong.into())
}

/// Runs every spec, a few at a time, each against a server that `start` makes for it, and fails if
/// a permutation answers otherwise than recorded, but for those that `excused` counts and checks.
pub fn all_answer_as_recorded<S>(
    excused: Option<&Excused>,
    start: impl Fn() -> (String, S) + Sync,
) {
    let mut wrong = String::new();
    let mut all = specs();
    all.retain(|(n, _)| excused.is_none_or(|e| !e.not.contains(&n.as_str())));
    for some in all.chunks(4) {
        let run = |(name, spec): &(String, Spec)| {
            let text = std::fs::read_to_string(dir().join(format!("out/{name}.out")));
            let text = text.unwrap_or_else(|_| panic!("{name} was never recorded"));
            let theirs: Vec<String> = text.lines().map(String::from).collect();
            let (addr, _server) = start();
            let (ours, left) = match excused {
                None => (spec::run(&addr, spec, Some(&theirs)), Vec::new()),
                Some(_) => spec::run_and(&addr, spec, Some(&theirs), spec::orders::left),
            };
            let (differ, mut wrong) = compare(&ours, &theirs);
            let excuse = excused.and_then(|e| {
                let of = |all: &[(&str, usize)]| Some(all.iter().find(|(n, _)| n == name)?.1);
                let counted = of(e.by).or_else(|| Some(of(e.up_to)?.min(differ.len())))?;
                Some((e.check, counted))
            });
            let counted = excuse.map_or(0, |(_, n)| n);
            if differ.len() != counted {
                let n = differ.len();
                let _ = writeln!(wrong, "  {n} permutations differ, not {counted}");
            }
            for (i, how) in differ {
                let lines = spec::permutations(&ours).nth(i).unwrap();
                let ran = Ran {
                    which: i,
                    lines,
                    rows: left.get(i).map_or(&[], |rows| &rows[..]),
                };
                match excuse.map(|(check, _)| check(&addr, spec, &ran)) {
                    None => wrong += &how,
                    Some(Err(e)) => wrong += &format!("{how}{e}\n"),
                    Some(Ok(())) => {}
                }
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
