//! Whether some order of the transactions that committed, one after another, gives what they were
//! answered and what they left behind.

use std::collections::BTreeMap;

use super::{ANSWERS, Client, Due, Spec, login, run_steps};

/// A permutation that ran, by its number: what it answered and the rows that it left.
pub struct Ran<'a> {
    pub which: usize,
    pub lines: &'a [String],
    pub rows: &'a [String],
}

/// What the steps were answered, without the order of their rows, and the tables' rows at the end.
#[derive(Debug, PartialEq)]
struct Told {
    answers: BTreeMap<String, Vec<String>>,
    left: Vec<String>,
}

/// The rows of every table.
pub fn left(c: &mut Client) -> Vec<String> {
    let tables = "select relname from pg_class where relkind = 'r' and relnamespace = \
                  'public'::regnamespace order by relname";
    let named = |l: String| l.strip_prefix("row ").map(String::from);
    let names: Vec<String> = c.query(tables).into_iter().filter_map(named).collect();
    let mut all = Vec::new();
    for t in names {
        let mut rows = c.query(&format!("select * from \"{t}\""));
        rows.sort();
        all.extend(rows.into_iter().map(|r| format!("left in {t}: {r}")));
    }
    all
}

/// `lines` of a permutation, after which `left` was there.
fn told(lines: &[String], left: Vec<String>) -> Told {
    let mut answers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut now = None;
    for l in lines {
        if let Some(step) = l.strip_prefix("answer ") {
            now = Some(step.to_string());
        } else if let Some(line) = l.strip_prefix("  ")
            && let Some(step) = &now
        {
            answers.entry(step.clone()).or_default().push(line.into());
        } else {
            now = None;
        }
    }
    answers.values_mut().for_each(|a| a.sort());
    Told { answers, left }
}

/// Every order of `all`.
fn orders<T: Copy>(all: &[T]) -> Vec<Vec<T>> {
    if all.is_empty() {
        return vec![Vec::new()];
    }
    let mut out = Vec::new();
    for i in 0..all.len() {
        let mut rest = all.to_vec();
        let first = rest.remove(i);
        out.extend(orders(&rest).into_iter().map(|mut o| {
            o.insert(0, first);
            o
        }));
    }
    out
}

/// Runs those sessions of a permutation of `spec` that did not fail, one after another in every order. An error says what is wrong: a failure that is not
/// `40001`, that all failed, that a step waits for nobody, or that no order gives the same.
pub fn some_order_gives(addr: &str, spec: &Spec, ran: &Ran<'_>) -> Result<(), String> {
    let steps = &spec.permutations[ran.which];
    let ours = told(ran.lines, ran.rows.to_vec());
    let failed = |step: &String| ours.answers[step].iter().any(|l| l.starts_with("error"));
    let mut committed = Vec::new();
    for s in &spec.sessions {
        let of = |step: &&String| s.steps.iter().any(|(name, _)| name == *step);
        let mine: Vec<&String> = steps.iter().filter(of).collect();
        let Some(first) = mine.iter().find(|step| failed(step)) else {
            committed.push(mine);
            continue;
        };
        let refused = |l: &String| l.starts_with("error") && !l.contains("| C 40001 |");
        if let Some(l) = ours.answers[*first].iter().find(|l| refused(l)) {
            return Err(format!("{first} fails with {l}"));
        }
        let over = |l: &String| l == "done ROLLBACK" || l.starts_with("error");
        let last = mine.last().expect("it has the one that failed");
        if !ours.answers[*last].iter().any(over) {
            return Err(format!("{} goes on after its failure", s.name));
        }
    }
    if committed.is_empty() {
        return Err("nobody commits".into());
    }
    let mut met = String::new();
    for order in orders(&(0..committed.len()).collect::<Vec<_>>()) {
        let steps = order.iter().flat_map(|i| committed[*i].iter());
        let steps: Vec<String> = steps.map(|s| (*s).clone()).collect();
        let mut due = Due {
            lines: None,
            from: 0,
            // Nobody waits for another here: one that is slow must not be overtaken by the next.
            patience: ANSWERS,
            out: Vec::new(),
        };
        let rows = run_steps(addr, spec, &steps, &mut login(addr), &mut due, left);
        if due.out.iter().any(|l| l == "waits") {
            return Err(format!("a step waits, one after another: {:?}", due.out));
        }
        let theirs = told(&due.out, rows);
        let same = theirs.left == ours.left
            && theirs
                .answers
                .iter()
                .all(|(step, a)| ours.answers.get(step) == Some(a));
        if same {
            return Ok(());
        }
        met += &format!("  {steps:?}: {theirs:?}\n");
    }
    Err(format!("no order gives {ours:?}:\n{met}"))
}
