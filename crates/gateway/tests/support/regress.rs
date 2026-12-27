//! Runs the recorded regression files of the gateway's `tests/regress` against servers of the
//! caller's.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;

use crate::client::{Client, message};
use crate::names::{named_in_texts, targets, words};
use crate::split::split;
use crate::steady::{self, Ran, Served, is_left};

pub fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../gateway/tests/regress")
}

/// The files the executor's harness has already.
fn shared() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../exec/tests/regress/pg17")
}

/// pgvector's files.
fn of_pgvector() -> PathBuf {
    dir().join("pgvector")
}

/// The files run, by name: all, or the one `PSCALE_ORACLE_ONLY` names, whose refused statements
/// are then printed too.
pub fn files() -> Vec<(String, String)> {
    let only = std::env::var("PSCALE_ORACLE_ONLY").ok();
    let mut all: Vec<(String, String)> = [dir().join("pg17"), shared(), of_pgvector()]
        .iter()
        .flat_map(|d| std::fs::read_dir(d).unwrap())
        .map(|f| f.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "sql"))
        .map(|p| {
            let name = p.file_stem().unwrap().to_str().unwrap();
            let name = match p.starts_with(of_pgvector()) {
                true => format!("pgvector_{name}"),
                false => name.to_string(),
            };
            let text = std::fs::read_to_string(&p).unwrap();
            // The tables that most of these read: nothing in them needs those to be temporary, nor
            // that two of them refer to themselves; nor that vacuuming those of MERGE's is off.
            let text = match matches!(&*name, "window" | "with" | "returning") {
                true => text
                    .replace("CREATE TEMPORARY TABLE", "CREATE TABLE")
                    .replace("CREATE TEMP TABLE", "CREATE TABLE")
                    .replace("create temp table", "create table")
                    .replace(" REFERENCES department", "")
                    .replace(" REFERENCES tree(id)", ""),
                false if name == "merge" => text.replace("WITH (autovacuum_enabled=off)", ""),
                false => text,
            };
            (name, text)
        })
        .filter(|(n, _)| n != "test_setup" && only.as_ref().is_none_or(|o| n == o))
        .collect();
    all.sort();
    all
}

/// Whether the rows of `sql` come in an order it asks for, not only those of a subquery or window.
fn is_ordered(sql: &str) -> bool {
    let mut deep = 0;
    let outer = sql.chars().filter(|c| {
        deep += i32::from(*c == '(');
        let kept = deep == 0;
        deep -= i32::from(*c == ')');
        kept
    });
    words(&outer.collect::<String>())
        .windows(2)
        .any(|w| w[0] == "order" && w[1] == "by")
}

/// An answer as it is compared: rows without an order sorted, one that is long cut to its
/// beginning, its length and a hash of all of it.
fn normal(sql: &str, answer: &[String]) -> Vec<String> {
    // The only thing that `VACUUM` says and Postgres's does not (`upkeep.txt` shows it).
    let said = |l: &&String| !l.contains("| M VACUUM does nothing here:");
    let answer = answer.iter().filter(said);
    let mut answer: Vec<String> = answer
        .map(|l| super::client::numbered(&l.replace('\n', "\\n")))
        .collect();
    if !is_ordered(sql) {
        for of in ["row ", "data "] {
            for rows in answer.chunk_by_mut(|a, b| a.starts_with(of) && b.starts_with(of)) {
                rows.sort();
            }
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

/// `\copy t TO` and then `\copy t2 FROM` a file, as an insert of the rows of the first table
/// into the second.
fn copied(command: &str, from: &mut String) -> Option<String> {
    match words(command).as_slice() {
        [copy, table, to, ..] if copy == "copy" && to == "to" => {
            *from = table.clone();
            None
        }
        [copy, table, ..] if copy == "copy" => {
            Some(format!("insert into {table} select * from {from}"))
        }
        _ => None,
    }
}

/// Runs the statements of `text`; a psql command answers nothing, but for a copy.
pub fn run(c: &mut Client, text: &str) -> Vec<(String, Vec<String>)> {
    let (mut file, mut table) = (String::new(), String::new());
    let mut out = Vec::new();
    for sql in split(text) {
        if sql.starts_with('\\') {
            if let Some((_, f)) = sql.rsplit_once("/data/") {
                file = f.trim_end_matches('\'').to_string();
            } else if let Some(insert) = copied(&sql, &mut table) {
                let answer = normal(&insert, &c.query(&insert));
                out.push((insert, answer));
            }
            continue;
        }
        let answer = match sql.split_once(";\n") {
            Some((copy, data)) if copy.to_lowercase().contains("from stdin") => {
                let messages = [message(b'd', data.as_bytes()), message(b'c', b"")];
                c.copied.push_back(messages.concat());
                let answer = c.query(copy);
                c.copied.clear();
                answer
            }
            _ => c.query(load(&sql, &file).as_ref().unwrap_or(&sql)),
        };
        let answer = normal(&sql, &answer);
        out.push((sql, answer));
    }
    out
}

/// The statements of `setup.sql` for the tables that `text` reads.
pub fn setup(text: &str) -> String {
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

#[allow(dead_code)]
pub fn login(addr: &str) -> Client {
    login_with(addr, &[])
}

/// The same with other settings too.
fn login_with(addr: &str, more: &[(&str, &str)]) -> Client {
    let all = [&[("database", "o"), ("TimeZone", "UTC")], more].concat();
    Client::login(addr, &all).unwrap()
}

pub fn is_error(a: &[String]) -> bool {
    a.iter().any(|l| l.starts_with("error"))
}

fn is_refused(a: &[String]) -> bool {
    a.iter()
        .any(|l| l.starts_with("error") && l.contains("| C 0A000"))
}

/// Whether both answered with a plan. Plans are each server's own, and no measure of the other's.
fn are_plans(ours: &[String], theirs: &[String]) -> bool {
    let is = |a: &[String]| {
        a.first()
            .is_some_and(|l| l.starts_with("columns QUERY PLAN:"))
    };
    is(ours) && is(theirs)
}

/// How a file's statements answered.
#[derive(Default)]
struct Counts {
    plans: usize,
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
        let mut named = words(sql);
        named.extend(named_in_texts(sql));
        self.apart || named.iter().any(|w| self.names.contains(w))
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
            (None, Some((_, answer))) => answer.push(super::client::numbered(l)),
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
fn check(
    addr: &str,
    (name, text): &(String, String),
    (known, floors): (&BTreeMap<String, String>, &BTreeMap<String, String>),
    settings: &[(&str, &str)],
) -> Ran<Counts> {
    let theirs = recorded(name);
    let mut c = login_with(addr, settings);
    let (mut counts, mut wrong, mut left) = (Counts::default(), String::new(), false);
    let mut differed = false;
    let mut trail = Trail::default();
    for (sql, answer) in run(&mut c, &setup(text)) {
        let expected = !is_error(&answer) || is_refused(&answer) || trail.depends(&sql);
        if !expected {
            return Ran {
                of: counts,
                wrong: format!("{name}: {sql}: {answer:?}\n"),
                left: answer.iter().any(|l| is_left(l)),
            };
        }
        if is_refused(&answer) {
            trail.names.extend(targets(&sql));
        }
    }
    let ours = run(&mut c, text);
    assert_eq!(ours.len(), theirs.len(), "{name}.out is stale");
    for (i, ((sql, ours), (_, theirs))) in ours.iter().zip(&theirs).enumerate() {
        // Without the data of a copy.
        let sql = sql.split(";\n").next().unwrap_or(sql);
        let id = format!("{name}:{i}");
        let same = ours == theirs;
        // No file is recorded with such an answer, so one is wrong even where it is not listed, as of a
        // statement that depends on what differs: then the counts say so.
        left |= !differed && ours.iter().any(|l| is_left(l));
        if same {
            counts.matched += 1;
            if known.contains_key(&id) {
                let _ = writeln!(wrong, "{id} matches now: drop its row of known.tsv");
            }
        } else if are_plans(ours, theirs) {
            counts.plans += 1;
            continue;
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
            differed = true;
            let _ = writeln!(wrong, "{id}: {sql}");
            for (who, answer) in [("ours", ours), ("theirs", theirs)] {
                answer.iter().for_each(|l| {
                    let _ = writeln!(wrong, "  {who:6} {l}");
                });
            }
        }
        trail.follow(sql, ours, theirs, !same);
    }
    let floor = floors.get(name).map_or("0\t0", |f| f);
    let is = format!("{}\t{}", counts.matched, counts.depends);
    if is != floor {
        let _ = writeln!(wrong, "{name}: {is} match and depend, floors.tsv: {floor}");
    }
    Ran {
        of: counts,
        wrong,
        left,
    }
}

/// Rows of a table of this test: what each is about, and the rest.
type Rows<'a> = &'a [(&'a str, &'a str)];

/// Runs every file, a few at a time, each against a server that `start` makes for it, and fails if
/// a statement answers otherwise than recorded. `known` are rows beside those of `known.tsv`, `floors` rows
/// in place of those of `floors.tsv`.
pub fn all_answer_as_recorded<S: Served>(
    known: Rows<'_>,
    floors: Rows<'_>,
    start: impl Fn() -> (String, S) + Sync,
) {
    these_answer_as_recorded(&files(), (known, floors), &[], start);
}

/// The same for the files of these names, in sessions with these settings.
#[allow(dead_code)]
pub fn some_answer_as_recorded<S: Served>(
    names: &[&str],
    settings: &[(&str, &str)],
    start: impl Fn() -> (String, S) + Sync,
) {
    let mut some = files();
    some.retain(|(name, _)| names.contains(&name.as_str()));
    these_answer_as_recorded(&some, (&[], &[]), settings, start);
}

fn these_answer_as_recorded<S: Served>(
    files: &[(String, String)],
    (known, floors): (Rows<'_>, Rows<'_>),
    settings: &[(&str, &str)],
    start: impl Fn() -> (String, S) + Sync,
) {
    let with = |file, own: Rows<'_>| {
        let mut rows = table(file);
        rows.extend(own.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        rows
    };
    let (known, floors) = (with("known.tsv", known), with("floors.tsv", floors));
    let mut wrong = String::new();
    for some in files.chunks(4) {
        let run = |file: &(String, String)| {
            steady::run(&file.0, &start, |addr| {
                check(addr, file, (&known, &floors), settings)
            })
        };
        let run = &run;
        let ran: Vec<_> = std::thread::scope(|s| {
            let running: Vec<_> = some.iter().map(|f| s.spawn(move || run(f))).collect();
            running.into_iter().map(|r| r.join().unwrap()).collect()
        });
        for ((n, w), (name, _)) in ran.into_iter().zip(some) {
            wrong += &w;
            show(&format!(
                "{name}\t{} matched, {} plans, {} refused, {} depend on those, {} listed",
                n.matched, n.plans, n.refused, n.depends, n.known
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}
