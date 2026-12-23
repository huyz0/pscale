//! What the load clients share.

use crate::client::{self, Client};

pub fn login(address: &str, database: &str) -> Client {
    Client::login(address, &[("database", database)]).expect("logs in")
}

pub fn run(c: &mut Client, sql: &str) {
    let end = c.query(sql);
    assert!(
        !end.iter().any(|l| l.starts_with("error")),
        "{sql}: {end:?}"
    );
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

/// `Bind` of statement `s{i}`, `Describe`, `Execute` and `Sync`, and their answers.
pub fn execute(c: &mut Client, i: usize, params: &[String]) {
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
    loop {
        let (tag, body) = c.message().expect("answers");
        assert!(tag != b'E', "{}", String::from_utf8_lossy(&body));
        if tag == b'Z' {
            return;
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
