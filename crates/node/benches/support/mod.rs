//! What the load clients share.

use crate::client::{self, Client};

pub fn login(address: &str, database: &str) -> Client {
    Client::login(address, &[("database", database)]).expect("logs in")
}

pub fn run(c: &mut Client, sql: &str) {
    assert!(try_run(c, sql), "{sql}: 40001");
}

/// The same; false if it is refused with `40001`.
pub fn try_run(c: &mut Client, sql: &str) -> bool {
    let end = c.query(sql);
    let refused = end.iter().find(|l| l.starts_with("error"));
    let again = refused.is_some_and(|e| e.contains("| C 40001 |"));
    assert!(again || refused.is_none(), "{sql}: {end:?}");
    !again
}

/// Prepares `sqls` as statements `s0`, `s1` and so on.
pub fn parse(c: &mut Client, sqls: &[&str]) {
    for (i, sql) in sqls.iter().enumerate() {
        c.send(b'P', format!("s{i}\0{sql}\0\0\0").as_bytes());
        c.send(b'S', b"");
        let end = c.until_ready();
        assert!(end[0].starts_with("parse"), "{end:?}");
    }
}

/// `Bind` of statement `s{i}`, `Describe`, `Execute` and `Sync`, and their answers. False if it is refused with `40001`.
#[must_use]
pub fn execute(c: &mut Client, i: usize, params: &[String]) -> bool {
    let mut b = format!("\0s{i}\0\0\0").into_bytes();
    b.extend_from_slice(&(params.len() as u16).to_be_bytes());
    for p in params {
        b.extend_from_slice(&(p.len() as u32).to_be_bytes());
        b.extend_from_slice(p.as_bytes());
    }
    b.extend_from_slice(&[0, 0]);
    let mut all = client::message(b'B', &b);
    all.extend_from_slice(&client::message(b'D', b"P\0"));
    all.extend_from_slice(&client::message(b'E', &[0; 5]));
    all.extend_from_slice(&client::message(b'S', b""));
    c.raw(&all);
    let mut done = true;
    loop {
        let (tag, body) = c.message().expect("answers");
        if tag == b'E' {
            let text = String::from_utf8_lossy(&body);
            assert!(text.contains("\0C40001\0"), "{text}");
            done = false;
        }
        if tag == b'Z' {
            return done;
        }
    }
}

/// CPU time of process `pid` and all below it, in 1/100 s, dead children included.
pub fn ticks(pid: u32) -> u64 {
    let mut all = Vec::new();
    for e in std::fs::read_dir("/proc").expect("/proc").flatten() {
        let Ok(text) = std::fs::read_to_string(e.path().join("stat")) else {
            continue;
        };
        let (Some(id), Some((_, rest))) = (text.split(' ').next(), text.rsplit_once(") ")) else {
            continue;
        };
        let f: Vec<&str> = rest.split(' ').collect();
        let n = |i: usize| f[i].parse::<u64>().unwrap_or(0);
        if id.parse() == Ok(pid) {
            all.push(n(11) + n(12) + n(13) + n(14));
        } else if f[1].parse() == Ok(pid) {
            all.push(n(11) + n(12));
        }
    }
    all.iter().sum()
}
