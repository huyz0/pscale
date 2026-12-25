//! `ALTER TABLE` that stores the rows of a table anew, beside writers: every row that was written is
//! there, once, and by all of the ways to it.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

use super::altered::{LEVELS, done, state};
use super::client::Client;

/// Changes that begin and end with a table of the same columns.
const REWRITES: [&[&str]; 5] = [
    &[
        "alter table t alter b type text",
        "alter table t alter b type int using b::int",
    ],
    &[
        "alter table t drop constraint t_pkey",
        "alter table t add primary key (a)",
    ],
    &[
        "alter table t alter a type bigint, alter b type bigint",
        "alter table t alter a type int",
        "alter table t alter b type int",
    ],
    &[
        "alter table t drop constraint t_pkey, add constraint t_pkey primary key (b, a)",
        "alter table t alter b type text, add constraint positive check (length(b) > 0)",
        "alter table t drop constraint positive, drop constraint t_pkey",
        "alter table t alter b type int using b::int, add primary key (a)",
    ],
    &[
        "alter table t add d int default 4",
        "alter table t alter c type varchar(9) using c || d, alter d type text",
        "alter table t alter c type text using left(c, 1), drop d",
    ],
];

/// Ends the writers, also when what they are beside fails.
struct Stop<'a>(&'a AtomicBool);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
    }
}

/// A session that writes rows of its own, `from` on, and looks for them. The count of those it left.
fn write(c: &mut Client, from: usize, over: &AtomicBool) -> usize {
    let mut kept = 0;
    // The error of a statement that met a change, which has no effect then.
    let mut run = |sql: &str| {
        let answer = c.query(sql);
        let state = state(&answer);
        let known = [None, Some("40001"), Some("40P01"), Some("25P02")];
        assert!(known.contains(&state), "{sql}: {answer:?}");
        state.is_none().then_some(answer)
    };
    for n in 0.. {
        if over.load(Relaxed) {
            break;
        }
        let (a, b) = (from + n, 7 * from + n);
        if run(&format!("insert into t values ({a}, '{b}', 'c')")).is_none() {
            continue;
        }
        kept += 1;
        if n % 3 == 0 && run(&format!("update t set b = '{a}' where b = '{b}'")).is_some() {
            let old = run(&format!("select a from t where b = '{b}'"));
            assert!(old.is_none_or(|r| r.len() == 3), "{b}");
        }
        let b = run(&format!("select b from t where a = {a}"));
        let b = b.map(|r| r[1].strip_prefix("row ").unwrap().to_owned());
        if let Some(b) = b {
            assert!(n % 3 == 0 || b == (7 * from + n).to_string(), "{a}: {b}");
            for sql in [
                format!("select a, b from t where b = '{b}'"),
                format!("select a, b from t where a + 0 = {a}"),
            ] {
                let rows = run(&sql);
                assert!(
                    rows.as_ref()
                        .is_none_or(|r| r[1] == format!("row {a} | {b}")),
                    "{sql}: {rows:?}"
                );
            }
        }
        if n % 4 == 0 {
            run("begin");
            let two =
                [(); 2].map(|()| run("select count(*), count(distinct b) from t where a < 0"));
            for r in two.iter().flatten() {
                assert_eq!(r[1], "row 300 | 300");
            }
            let ended = two[1].is_some() && run(&format!("delete from t where a = {a}")).is_some();
            let ended = ended && run("commit").is_some();
            kept -= usize::from(ended);
            if !ended {
                run("rollback");
            }
        }
    }
    kept
}

pub fn no_row_is_lost_or_doubled(mut all: Vec<Client>, with: &str, times: usize) {
    let mut ddl = all.pop().unwrap();
    for (c, level) in all.iter_mut().zip(LEVELS) {
        done(c, &format!("set default_transaction_isolation = '{level}'"));
    }
    for change in (0..times).map(|i| REWRITES[i % REWRITES.len()]) {
        let table = format!("create table t (a int primary key, b int, c text) {with}");
        done(&mut ddl, &table);
        done(&mut ddl, "create unique index on t (b)");
        done(
            &mut ddl,
            "insert into t select -i, -i, 'c' from generate_series(1, 300) i",
        );
        let (over, kept) = (AtomicBool::new(false), AtomicUsize::new(300));
        std::thread::scope(|threads| {
            for (i, c) in all.iter_mut().enumerate() {
                let (over, kept) = (&over, &kept);
                threads.spawn(move || kept.fetch_add(write(c, (i + 1) * 1_000_000, over), Relaxed));
            }
            let _stop = Stop(&over);
            for end in ["rollback", "commit", "commit"] {
                for sql in change {
                    loop {
                        done(&mut ddl, "begin");
                        let answer = ddl.query(sql);
                        match state(&answer) {
                            None => break,
                            Some(s) => assert!(["40001", "40P01"].contains(&s), "{answer:?}"),
                        }
                        done(&mut ddl, "rollback");
                    }
                    done(&mut ddl, end);
                    if end == "rollback" {
                        break;
                    }
                }
            }
        });
        let count = format!("row {0} | {0} | {0}", kept.load(Relaxed));
        let sql = "select count(*), count(distinct a), count(distinct b) from t";
        assert_eq!(done(&mut ddl, sql)[1], count, "{change:?}");
        done(&mut ddl, "drop table t");
    }
}
