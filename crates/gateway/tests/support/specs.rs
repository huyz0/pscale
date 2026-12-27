//! Runs the recorded isolation specs of the gateway's `tests/isolation` against servers of the
//! caller's.

use std::fmt::Write as _;
use std::path::PathBuf;

use crate::spec::orders::Ran;
use crate::spec::{self, Spec};
use crate::steady::{self, Served, is_left};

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

/// Runs one spec at `addr` and tells what is wrong with its permutations.
fn check(
    addr: &str,
    (name, spec): (&str, &Spec),
    theirs: &[String],
    excused: Option<&Excused>,
) -> steady::Ran<()> {
    let (ours, rows) = match excused {
        None => (spec::run(addr, spec, Some(theirs)), Vec::new()),
        Some(_) => spec::run_and(addr, spec, Some(theirs), spec::orders::left),
    };
    let (differ, mut wrong) = compare(&ours, theirs);
    let excuse = excused.and_then(|e| {
        let of = |all: &[(&str, usize)]| Some(all.iter().find(|(n, _)| *n == name)?.1);
        let counted = of(e.by).or_else(|| Some(of(e.up_to)?.min(differ.len())))?;
        Some((e.check, counted))
    });
    let counted = excuse.map_or(0, |(_, n)| n);
    if differ.len() != counted {
        let n = differ.len();
        let _ = writeln!(wrong, "  {n} permutations differ, not {counted}");
    }
    let judged = differ.into_iter().map(|(i, how)| {
        let ran = Ran {
            which: i,
            lines: spec::permutations(&ours).nth(i).unwrap(),
            rows: rows.get(i).map_or(&[], |rows| &rows[..]),
        };
        let found = excuse.map(|(check, _)| check(addr, spec, &ran));
        (how, found.unwrap_or(Err(String::new())))
    });
    judge(judged, wrong)
}

/// What is wrong, after `wrong`, with permutations that differ, each by a [`difference`] that is excused if
/// it comes with `Ok`. One that nothing excuses must itself begin with an answer that [`is_left`] for them to
/// be run again.
fn judge(
    differ: impl Iterator<Item = (String, Result<(), String>)>,
    mut wrong: String,
) -> steady::Ran<()> {
    let (mut left, mut other) = (false, false);
    for (how, excused) in differ {
        let first = how.lines().find_map(|l| l.strip_prefix("  ours   "));
        let moved = first.is_some_and(|l| is_left(l.trim_start()));
        left |= moved;
        let Err(e) = excused else { continue };
        other |= !moved;
        wrong += &how;
        if !e.is_empty() {
            let _ = writeln!(wrong, "{e}");
        }
    }
    steady::Ran {
        of: (),
        wrong,
        left: left && !other,
    }
}

#[test]
fn only_permutations_that_all_begin_with_a_lost_leader_are_run_again() {
    let lines = |answer: &str| ["step a", "answer a", answer, "  ready I"].map(String::from);
    let theirs = lines("  row 1");
    let moved = pscale_wire::moved();
    let moved = format!("  error | S ERROR | C 40001 | M {}", moved.message);
    let moved = difference(&lines(&moved), &theirs).unwrap();
    let other = difference(&lines("  row 2"), &theirs).unwrap();
    let left = |differ: &[(&str, bool)]| {
        let excused = |ok: bool| if ok { Ok(()) } else { Err("no order".into()) };
        let differ = differ
            .iter()
            .map(|(how, ok)| (how.to_string(), excused(*ok)));
        judge(differ, String::new()).left
    };
    assert!(left(&[(&moved, false)]));
    // The count of those excused may be wrong because of it.
    assert!(left(&[(&moved, true), (&other, true)]));
    assert!(left(&[(&moved, false), (&other, true)]));
    assert!(!left(&[(&moved, false), (&other, false)]));
    assert!(!left(&[(&other, false)]));
    assert!(!left(&[(&other, true)]));
}

/// Runs every spec, a few at a time, each against a server that `start` makes for it, and fails if
/// a permutation answers otherwise than recorded, but for those that `excused` counts and checks.
pub fn all_answer_as_recorded<S: Served>(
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
            let sessions = |addr: &str| check(addr, (name, spec), &theirs, excused);
            let ((), wrong) = steady::run(name, &start, sessions);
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
