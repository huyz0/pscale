//! Postgres's isolation specs (`src/test/isolation/specparse.y`) and running one: sessions whose
//! steps are interleaved, each step's answer or that it waits.

use std::collections::BTreeMap;
use std::time::Duration;

use super::client::Client;

#[path = "spec/orders.rs"]
#[allow(dead_code)]
pub mod orders;

#[derive(Default, Debug)]
struct Session {
    name: String,
    setup: Vec<String>,
    teardown: Vec<String>,
    steps: Vec<(String, String)>,
}

#[derive(Default, Debug)]
pub struct Spec {
    setup: Vec<String>,
    teardown: Vec<String>,
    sessions: Vec<Session>,
    permutations: Vec<Vec<String>>,
}

/// Words, `{ sql }` blocks and what is in parentheses after a permutation's step.
fn tokens(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        let Some(c) = rest.chars().next() else {
            return out;
        };
        let end = match c {
            '#' => {
                rest = rest.find('\n').map_or("", |e| &rest[e..]);
                continue;
            }
            '{' => rest.find('}').unwrap() + 1,
            '(' => rest.find(')').unwrap() + 1,
            '"' => rest[1..].find('"').unwrap() + 2,
            _ => rest
                .find(|c: char| c.is_whitespace() || "{(\"#".contains(c))
                .unwrap_or(rest.len()),
        };
        out.push(rest[..end].trim_matches('"').to_string());
        rest = &rest[end..];
    }
}

impl Spec {
    pub fn parse(text: &str) -> Spec {
        let mut spec = Spec::default();
        let mut all = tokens(text).into_iter().peekable();
        let sql = |t: Option<String>| {
            let t = t.unwrap();
            t.trim_matches(['{', '}']).trim().to_string()
        };
        while let Some(t) = all.next() {
            match &*t {
                "setup" | "teardown" => {
                    let sql = sql(all.next());
                    let last = spec.sessions.last_mut();
                    match (&*t, last) {
                        ("setup", Some(s)) => s.setup.push(sql),
                        ("setup", None) => spec.setup.push(sql),
                        (_, Some(s)) => s.teardown.push(sql),
                        (_, None) => spec.teardown.push(sql),
                    }
                }
                "session" => spec.sessions.push(Session {
                    name: all.next().unwrap(),
                    ..Session::default()
                }),
                "step" => {
                    let name = all.next().unwrap();
                    let step = (name, sql(all.next()));
                    spec.sessions.last_mut().unwrap().steps.push(step);
                }
                "permutation" => {
                    let mut steps = Vec::new();
                    while let Some(s) = all.next_if(|t| t != "permutation") {
                        // When a step's end is told of is seen here, not annotated.
                        if !s.starts_with('(') {
                            steps.push(s);
                        }
                    }
                    spec.permutations.push(steps);
                }
                other => panic!("a spec with {other}"),
            }
        }
        if spec.permutations.is_empty() {
            let steps: Vec<Vec<String>> = spec
                .sessions
                .iter()
                .map(|s| s.steps.iter().map(|(n, _)| n.clone()).collect())
                .collect();
            interleave(
                &steps,
                &mut vec![0; steps.len()],
                &mut Vec::new(),
                &mut spec,
            );
        }
        spec
    }

    fn step(&self, name: &str) -> (&Session, &str) {
        let found = self.sessions.iter().find_map(|s| {
            let step = s.steps.iter().find(|(n, _)| n == name);
            step.map(|(_, sql)| (s, &**sql))
        });
        found.unwrap_or_else(|| panic!("no step {name}"))
    }
}

/// Every order of all sessions' steps.
fn interleave(steps: &[Vec<String>], at: &mut Vec<usize>, now: &mut Vec<String>, out: &mut Spec) {
    let mut whole = true;
    for i in 0..steps.len() {
        if at[i] < steps[i].len() {
            whole = false;
            now.push(steps[i][at[i]].clone());
            at[i] += 1;
            interleave(steps, at, now, out);
            at[i] -= 1;
            now.pop();
        }
    }
    if whole {
        out.permutations.push(now.clone());
    }
}

/// How long a step is watched before it is said to wait.
const WAITS: Duration = Duration::from_millis(150);

/// How long one is watched that is to answer.
const ANSWERS: Duration = Duration::from_secs(20);

/// The recording being replayed: it says where an answer is due, so that a slow server is
/// waited for, and one that answers too early is found out.
struct Due<'a> {
    /// The recording of the permutation that runs, which began at line `from` of `out`.
    lines: Option<&'a [String]>,
    from: usize,
    /// Without a recording: how long a step is watched before it is said to wait.
    patience: Duration,
    out: Vec<String>,
}

/// Each permutation of a recording: one that answers otherwise says nothing about the next.
pub fn permutations(lines: &[String]) -> impl Iterator<Item = &[String]> {
    let all = lines.chunk_by(|_, next| !next.starts_with("permutation"));
    all.filter(|p| !p.is_empty())
}

impl Due<'_> {
    fn say(&mut self, line: String) {
        self.out.push(line.replace('\n', " "));
    }

    /// Whether `c`, which runs `step`, answers now. A step that just `began` and is to wait is watched for as
    /// long as when it was recorded: on a busy machine it may take a while to stand in the queue, and the
    /// next one must not overtake it there.
    fn answers(&mut self, c: &mut Client, step: &str, began: bool) -> bool {
        let Some(lines) = &self.lines else {
            return c.answers(self.patience);
        };
        // The lines of both are the same so far, or the permutation is wrong already.
        let next = lines.get(self.out.len() - self.from);
        let waits = next.is_none_or(|l| *l != format!("answer {step}"));
        c.answers(match (waits, began) {
            (true, true) => WAITS,
            (true, false) => WAITS / 10,
            (false, _) => ANSWERS,
        })
    }

    fn answer(&mut self, c: &mut Client, step: &str) {
        self.say(format!("answer {step}"));
        c.until_ready()
            .into_iter()
            .for_each(|l| self.say(format!("  {l}")));
    }
}

/// Runs the permutations of `spec` one after another; `theirs` is the recording to follow.
pub fn run(addr: &str, spec: &Spec, theirs: Option<&[String]>) -> Vec<String> {
    run_and(addr, spec, theirs, |_| Vec::new()).0
}

/// The same, and what `then` finds after the steps of each.
pub fn run_and(
    addr: &str,
    spec: &Spec,
    theirs: Option<&[String]>,
    then: impl Fn(&mut Client) -> Vec<String>,
) -> (Vec<String>, Vec<Vec<String>>) {
    let mut recorded = theirs.map(permutations);
    let mut admin = login(addr);
    let (mut out, mut found) = (Vec::new(), Vec::new());
    for steps in &spec.permutations {
        let mut due = Due {
            lines: recorded.as_mut().map(|r| r.next().unwrap_or_default()),
            from: out.len(),
            patience: WAITS,
            out,
        };
        found.push(run_steps(addr, spec, steps, &mut admin, &mut due, &then));
        out = due.out;
    }
    (out, found)
}

fn login(addr: &str) -> Client {
    Client::login(addr, &[("database", "o"), ("TimeZone", "UTC")]).unwrap()
}

/// What `sql` fails with, if it does.
fn quiet(due: &mut Due<'_>, c: &mut Client, sql: &str) {
    let lines = c.query(sql).into_iter();
    lines
        .filter(|l| l.starts_with("error"))
        .for_each(|l| due.say(format!("  {l}")));
}

/// Runs one permutation, `steps`, and answers what `then` finds once they are over.
fn run_steps(
    addr: &str,
    spec: &Spec,
    steps: &[String],
    admin: &mut Client,
    due: &mut Due<'_>,
    then: impl Fn(&mut Client) -> Vec<String>,
) -> Vec<String> {
    due.say(format!("permutation {}", steps.join(" ")));
    for sql in &spec.setup {
        quiet(due, admin, sql);
    }
    let mut all: BTreeMap<&str, Client> = BTreeMap::new();
    for s in &spec.sessions {
        let mut c = login(addr);
        for sql in &s.setup {
            quiet(due, &mut c, sql);
        }
        all.insert(&s.name, c);
    }
    let mut waiting: Vec<(&str, &str)> = Vec::new();
    for name in steps {
        let (s, sql) = spec.step(name);
        if let Some(i) = waiting.iter().position(|(who, _)| *who == s.name) {
            let (who, step) = waiting.remove(i);
            due.answer(all.get_mut(who).unwrap(), step);
        }
        due.say(format!("step {name}: {sql}"));
        let c = all.get_mut(&*s.name).unwrap();
        c.send(b'Q', &[sql.as_bytes(), b"\0"].concat());
        if due.answers(c, name, true) {
            due.answer(c, name);
        } else {
            due.say("waits".into());
            waiting.push((&s.name, name));
        }
        settle(due, &mut all, &mut waiting, Some(name));
    }
    while !waiting.is_empty() {
        let (who, step) = waiting.remove(0);
        due.answer(all.get_mut(who).unwrap(), step);
    }
    let found = then(admin);
    for s in &spec.sessions {
        for sql in &s.teardown {
            quiet(due, all.get_mut(&*s.name).unwrap(), sql);
        }
    }
    // Their transactions are over before the next begins.
    for c in all.values_mut() {
        c.query("rollback");
    }
    for sql in &spec.teardown {
        quiet(due, admin, sql);
    }
    found
}

/// Tells of the steps that no longer wait, but for the one that just began to.
fn settle<'a>(
    due: &mut Due<'_>,
    all: &mut BTreeMap<&str, Client>,
    waiting: &mut Vec<(&'a str, &'a str)>,
    new: Option<&str>,
) {
    let mut i = 0;
    while i < waiting.len() {
        let (who, step) = waiting[i];
        let c = all.get_mut(who).unwrap();
        if new != Some(step) && due.answers(c, step, false) {
            waiting.remove(i);
            due.answer(c, step);
            i = 0;
        } else {
            i += 1;
        }
    }
}
