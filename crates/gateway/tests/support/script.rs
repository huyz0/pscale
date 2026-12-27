//! The scripts under `tests/oracle/`: sessions' messages, one a line, run the same way against
//! Postgres 17, which records the answers, and against this server.
//!
//! A line is a simple query of session `A`, or of the session an `@B ` before it names. A line
//! that ends with `\` goes on in the next, `#` begins a comment. `& <query>` does not wait for the
//! answer and shows whether one came; `?` waits for it, and `& \sync` does the same. The messages of the extended protocol:
//! `\parse name [oid ..] query`, `\bind portal statement [value ..] [format ..]` (a value is
//! `null`, `'text'` or `x'hex'`, the last sent as binary), `\describe s|p name`,
//! `\execute portal rows`, `\close s|p name`, `\flush`, and `\sync`, which reads the answers;
//! `-` is the unnamed one. `\copying` is followed by the messages that the next `COPY FROM STDIN`
//! is sent: data as `'text'`, with `\t`, `\n`, `\r` and `\\` in it, or `x'hex'`, and `done`,
//! `fail`, `flush`, `sync` or `query`. `\connect name=value ..` starts the session with settings, `\cancel`
//! cancels what it runs, `\quit` ends it.

use std::collections::BTreeMap;
use std::time::Duration;

use super::client::{Client, message};

/// One step and what answered it.
pub struct Step {
    pub line: String,
    pub answer: Vec<String>,
}

pub fn steps(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut open = false;
    for l in text.lines() {
        if !open && (l.trim().is_empty() || l.starts_with('#')) {
            continue;
        }
        let (body, more) = match l.strip_suffix('\\') {
            Some(b) => (b, true),
            None => (l, false),
        };
        if open {
            let last = out.last_mut().unwrap();
            last.push('\n');
            last.push_str(body);
        } else {
            out.push(body.to_string());
        }
        open = more;
    }
    out
}

fn name(s: &str) -> Vec<u8> {
    let mut v = if s == "-" { Vec::new() } else { s.into() };
    v.push(0);
    v
}

/// `[a b]` at the start of `s`, and what follows it.
fn list(s: &str) -> (&str, &str) {
    let s = s.trim_start();
    let Some(rest) = s.strip_prefix('[') else {
        return ("", s);
    };
    let mut quoted = false;
    let end = rest.find(|c| {
        quoted ^= c == '\'';
        c == ']' && !quoted
    });
    let end = end.expect("a list ends");
    (&rest[..end], rest[end + 1..].trim_start())
}

fn values(mut s: &str) -> Vec<(i16, Option<Vec<u8>>)> {
    let mut out = Vec::new();
    loop {
        s = s.trim_start();
        if s.is_empty() {
            return out;
        }
        if let Some(rest) = s.strip_prefix("null") {
            out.push((0, None));
            s = rest;
            continue;
        }
        let hex = s.starts_with('x');
        let body = s.trim_start_matches('x').strip_prefix('\'').expect(s);
        let end = body.find('\'').expect("a value ends");
        let v = &body[..end];
        s = &body[end + 1..];
        out.push(if hex {
            let digit = |i: usize| u8::from_str_radix(&v[i..i + 2], 16).unwrap();
            (1, Some((0..v.len()).step_by(2).map(digit).collect()))
        } else {
            (0, Some(v.as_bytes().to_vec()))
        });
    }
}

/// Sends one message of the extended protocol; `\sync` gives the answers.
pub fn extended(c: &mut Client, verb: &str, args: &str) -> Vec<String> {
    let (first, rest) = args.split_once(' ').unwrap_or((args, ""));
    match verb {
        "parse" => {
            let (oids, sql) = list(rest);
            let oids: Vec<u32> = oids
                .split_whitespace()
                .map(|o| o.parse().unwrap())
                .collect();
            let mut b = [name(first), name(sql)].concat();
            b.extend_from_slice(&(oids.len() as i16).to_be_bytes());
            oids.iter()
                .for_each(|o| b.extend_from_slice(&o.to_be_bytes()));
            c.send(b'P', &b);
        }
        "bind" => {
            let (statement, rest) = rest.split_once(' ').unwrap_or((rest, ""));
            let (params, rest) = list(rest);
            let params = values(params);
            let formats: Vec<i16> = list(rest)
                .0
                .split_whitespace()
                .map(|f| f.parse().unwrap())
                .collect();
            let mut b = [name(first), name(statement)].concat();
            let n = (params.len() as i16).to_be_bytes();
            b.extend_from_slice(&n);
            params
                .iter()
                .for_each(|(f, _)| b.extend_from_slice(&f.to_be_bytes()));
            b.extend_from_slice(&n);
            for (_, v) in &params {
                match v {
                    None => b.extend_from_slice(&(-1i32).to_be_bytes()),
                    Some(v) => {
                        b.extend_from_slice(&(v.len() as i32).to_be_bytes());
                        b.extend_from_slice(v);
                    }
                }
            }
            b.extend_from_slice(&(formats.len() as i16).to_be_bytes());
            formats
                .iter()
                .for_each(|f| b.extend_from_slice(&f.to_be_bytes()));
            c.send(b'B', &b);
        }
        "execute" => {
            let rows: i32 = rest.parse().unwrap_or(0);
            c.send(b'E', &[&name(first)[..], &rows.to_be_bytes()].concat());
        }
        "describe" | "close" => {
            let tag = if verb == "close" { b'C' } else { b'D' };
            let kind = first.to_ascii_uppercase().into_bytes();
            c.send(tag, &[kind, name(rest)].concat());
        }
        "flush" => c.send(b'H', b""),
        "sync" => {
            c.send(b'S', b"");
            return c.until_ready();
        }
        other => panic!("no message \\{other}"),
    }
    Vec::new()
}

/// The messages of `\copying`.
fn copying(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = s.trim_start();
    while !rest.is_empty() {
        if rest.starts_with(['\'', 'x']) {
            let end = rest.match_indices('\'').nth(1).expect("data ends").0 + 1;
            let value = values(&rest[..end]).remove(0).1.unwrap();
            let data = match rest.starts_with('x') {
                true => value,
                false => unescaped(&value),
            };
            out.extend(message(b'd', &data));
            rest = rest[end..].trim_start();
            continue;
        }
        let (word, after) = rest.split_once(' ').unwrap_or((rest, ""));
        out.extend(match word {
            "done" => message(b'c', b""),
            "fail" => message(b'f', b"told to\0"),
            "flush" => message(b'H', b""),
            "sync" => message(b'S', b""),
            "query" => message(b'Q', b"select 1\0"),
            other => panic!("no message {other} while copying"),
        });
        rest = after.trim_start();
    }
    out
}

fn unescaped(v: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut all = v.iter();
    while let Some(c) = all.next() {
        out.push(match (c, c == &b'\\') {
            (_, true) => match all.next().expect("something is escaped") {
                b't' => b'\t',
                b'n' => b'\n',
                b'r' => b'\r',
                c => *c,
            },
            (c, false) => *c,
        });
    }
    out
}

/// How long a query that waits for another session is watched before it is said to wait.
const WAITS: Duration = Duration::from_millis(250);

/// Runs a script on database `o` of the server at `addr`. Where `theirs`, the recording, has an
/// answer, a slow server is waited for. Every session starts with the options `of_all` too.
pub fn run(addr: &str, of_all: &[(&str, &str)], text: &str, theirs: &[Step]) -> Vec<Step> {
    let mut all: BTreeMap<String, Client> = BTreeMap::new();
    let login = |options: &[(&str, &str)]| {
        let given = [("database", "o"), ("TimeZone", "UTC")];
        Client::login(addr, &[&given, of_all, options].concat())
    };
    let mut out = Vec::new();
    let mut answered = std::collections::BTreeSet::new();
    for line in steps(text) {
        let (who, act) = match line.strip_prefix('@') {
            Some(rest) => rest.split_once(' ').expect("a session, then what it does"),
            None => ("A", &*line),
        };
        if let Some(options) = act.strip_prefix("\\connect") {
            let options: Vec<(&str, &str)> = options
                .split_whitespace()
                .map(|o| o.split_once('=').expect("name=value"))
                .collect();
            let options: Vec<(String, String)> = options
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.replace('+', " ")))
                .collect();
            let options: Vec<(&str, &str)> = options.iter().map(|(k, v)| (&**k, &**v)).collect();
            let answer = match login(&options) {
                Ok(mut c) => {
                    let mut answer = std::mem::take(&mut c.told);
                    answer.push("connected".into());
                    all.insert(who.into(), c);
                    answer
                }
                Err(e) => vec![e],
            };
            out.push(Step {
                line: line.clone(),
                answer,
            });
            continue;
        }
        let c = all
            .entry(who.into())
            .or_insert_with(|| login(&[]).expect("logs in"));
        let answer = if act == "?" {
            // Its `&` was answered at once, so nothing should come.
            if answered.remove(who) && !c.answers(WAITS) {
                vec!["no answer".into()]
            } else {
                c.until_ready()
            }
        } else if act == "\\cancel" {
            c.cancel();
            vec![]
        } else if act == "\\quit" {
            c.send(b'X', b"");
            all.remove(who);
            vec![]
        } else if let Some(q) = act.strip_prefix("& ") {
            match q {
                "\\sync" => c.send(b'S', b""),
                _ => c.send(b'Q', &[q.as_bytes(), b"\0"].concat()),
            }
            let due = theirs.get(out.len()).is_some_and(|s| s.answer != ["waits"]);
            if c.answers(if due { Duration::from_secs(20) } else { WAITS }) {
                answered.insert(who.to_owned());
                c.until_ready()
            } else {
                answered.remove(who);
                vec!["waits".into()]
            }
        } else if let Some(messages) = act.strip_prefix("\\copying ") {
            c.copied.push_back(copying(messages));
            vec![]
        } else if let Some(m) = act.strip_prefix('\\') {
            let (verb, args) = m.split_once(' ').unwrap_or((m, ""));
            extended(c, verb, args)
        } else {
            let answer = c.query(act);
            // A copy that was refused left them.
            c.copied.clear();
            answer
        };
        out.push(Step { line, answer });
    }
    out
}

pub fn transcript(steps: &[Step]) -> String {
    let mut out = String::new();
    for s in steps {
        out += &format!("> {}\n", s.line.replace('\n', "\n>   "));
        s.answer.iter().for_each(|a| out += &format!("{a}\n"));
    }
    out
}
