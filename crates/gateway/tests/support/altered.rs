//! `ALTER TABLE` beside writers, against a server or a cluster: no row is ever in the table that a
//! constraint of it forbids, and every statement answers for one form of the table.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

use super::client::Client;

pub const LEVELS: [&str; 3] = ["read committed", "repeatable read", "serializable"];

pub fn done(c: &mut Client, sql: &str) -> Vec<String> {
    let answer = c.query(sql);
    assert!(
        !answer.iter().any(|l| l.starts_with("error")),
        "{sql}: {answer:?}"
    );
    answer
}

/// The `SQLSTATE` of a refusal.
pub fn state(answer: &[String]) -> Option<&str> {
    let e = answer.iter().find(|l| l.starts_with("error"))?;
    Some(&e.split_once("C ").unwrap().1[..5])
}

/// A constraint, how it goes again, and the count of the rows that it forbids.
const CONSTRAINTS: [[&str; 3]; 5] = [
    [
        "alter table t add constraint c check (b < 10)",
        "alter table t drop constraint c",
        "select count(*) from t where b >= 10",
    ],
    [
        "alter table t alter b set not null",
        "alter table t alter b drop not null",
        // Not `b is null`, which the plan would answer by the constraint.
        "select count(*) from t where coalesce(b, -1) = -1",
    ],
    [
        "alter table t add constraint c unique (b)",
        "alter table t drop constraint c",
        "select count(*) from (select b + 0 from t where b is not null group by b + 0 having count(*) > 1) d",
    ],
    [
        "alter table t validate constraint n",
        "alter table t drop constraint n, add constraint n check (b <> 5) not valid",
        "select count(*) from t where b + 0 = 5",
    ],
    [
        "alter table t alter b set not null, add constraint c check (b < 10)",
        "alter table t alter b drop not null, drop constraint c",
        "select count(*) from t where coalesce(b, 10) >= 10",
    ],
];

/// Sessions of every level write rows that a constraint forbids while it comes and goes. Whenever
/// it is there, no such row is.
pub fn no_row_slips_past_a_constraint(mut all: Vec<Client>, with: &str, times: usize) {
    let mut ddl = all.pop().unwrap();
    let mut see = all.pop().unwrap();
    done(
        &mut ddl,
        &format!("create table t (a int primary key, b int) {with}"),
    );
    for [add, drop, broken] in CONSTRAINTS {
        done(
            &mut ddl,
            "alter table t add constraint n check (b <> 5) not valid",
        );
        let (over, refused) = (AtomicBool::new(false), AtomicUsize::new(0));
        let mut added = 0;
        std::thread::scope(|threads| {
            for (i, (c, level)) in all.iter_mut().zip(LEVELS).enumerate() {
                let (over, refused) = (&over, &refused);
                threads.spawn(move || {
                    done(c, &format!("set default_transaction_isolation = '{level}'"));
                    for n in 0.. {
                        if over.load(Relaxed) {
                            break;
                        }
                        let a = i * 1_000_000 + n;
                        let b = ["5", "12", "null", "7"][n % 4];
                        let insert = format!("insert into t values ({a}, {b})");
                        let sql = match n % 3 {
                            0 => vec![insert],
                            1 => vec!["begin".into(), "select count(*) from t".into(), insert],
                            _ => vec![
                                "begin".into(),
                                insert,
                                format!("update t set b = 12 where a = {a}"),
                            ],
                        };
                        let bad = sql.iter().find_map(|q| {
                            let answer = c.query(q);
                            state(&answer).map(str::to_owned).map(|s| (s, answer))
                        });
                        let bad = bad.or_else(|| {
                            let answer = c.query("commit");
                            state(&answer).map(str::to_owned).map(|s| (s, answer))
                        });
                        if let Some((state, answer)) = bad {
                            let known = ["23502", "23505", "23514", "40001", "40P01"];
                            assert!(known.contains(&&*state), "{sql:?}: {answer:?}");
                            refused.fetch_add(usize::from(state.starts_with("23")), Relaxed);
                            c.query("rollback");
                        }
                    }
                });
            }
            for _ in 0..times {
                let answer = ddl.query(add);
                if state(&answer).is_some() {
                    // The rows that are in its way.
                    assert!(
                        ["23502", "23505", "23514"].contains(&state(&answer).unwrap()),
                        "{answer:?}"
                    );
                    done(&mut ddl, "begin");
                    // Which locks the table.
                    done(&mut ddl, "alter table t alter b set default 7");
                    done(&mut ddl, "delete from t");
                    done(&mut ddl, add);
                    done(&mut ddl, "commit");
                }
                added += 1;
                for _ in 0..3 {
                    let seen = done(&mut see, broken);
                    assert_eq!(seen[1], "row 0", "after {add}: {seen:?}");
                }
                done(&mut ddl, drop);
            }
            over.store(true, Relaxed);
        });
        assert!(
            refused.load(Relaxed) > 0,
            "{add}: it met no writer, {added}"
        );
        done(&mut ddl, "delete from t");
        done(&mut ddl, "alter table t drop constraint n");
    }
}

/// A change of a column, and what the table's columns are called then.
const CHANGES: [(&str, &str); 3] = [
    ("alter table t drop column b", "a c d"),
    ("alter table t rename column b to e", "a e c d"),
    ("alter table t alter column b set default 9", "a b c d"),
];

/// Rows that are written while a column goes, or gets another name or default, hold every value
/// where it belongs, and once a session has met the new form it never meets the old one.
pub fn no_value_moves_when_a_column_changes(mut all: Vec<Client>, with: &str, times: usize) {
    let mut ddl = all.pop().unwrap();
    for (c, level) in all.iter_mut().zip(LEVELS) {
        done(c, &format!("set default_transaction_isolation = '{level}'"));
    }
    let known = ["42703", "42P01", "40001", "40P01"];
    for (round, (change, columns)) in (0..times).zip(CHANGES.iter().cycle()) {
        done(
            &mut ddl,
            &format!("create table t (a int primary key, b int default 3, c text, d int) {with}"),
        );
        let (over, written) = (AtomicBool::new(false), AtomicUsize::new(0));
        std::thread::scope(|threads| {
            for (i, c) in all.iter_mut().enumerate() {
                let (over, written) = (&over, &written);
                threads.spawn(move || {
                    let (mut n, mut last) = (0, false);
                    let mut changed = false;
                    while !last {
                        // One more after the change.
                        last = over.load(Relaxed);
                        let a = i * 1_000_000 + 2 * n;
                        n += 1;
                        for sql in [
                            format!("insert into t (a, c, d) values ({a}, 'c', 4) returning *"),
                            format!("insert into t (a, b, c, d) values ({a} + 1, 2, 'c', 4)"),
                            format!("update t set d = d where a = {a}"),
                            format!("select c, d from t where a = {a}"),
                        ] {
                            let answer = c.query(&sql);
                            if let Some(s) = state(&answer) {
                                assert!(known.contains(&s), "{sql}: {answer:?}");
                                changed |= s == "42703";
                                continue;
                            }
                            if sql.starts_with("insert") {
                                written.fetch_add(1, Relaxed);
                            }
                            if sql.contains("returning") {
                                let old = answer[1] == format!("row {a} | 3 | c | 4")
                                    && answer[0].contains(" b:");
                                assert!(!(old && (changed || last)), "{change}: {answer:?}");
                                changed |= !old;
                            } else if sql.contains("+ 1, 2") {
                                assert!(!changed || change.contains("default"), "{answer:?}");
                            } else if sql.starts_with("select") && answer.len() > 3 {
                                assert_eq!(answer[1], "row c | 4", "{answer:?}");
                            }
                        }
                    }
                    assert!(changed, "{change}");
                });
            }
            std::thread::sleep(std::time::Duration::from_millis((round / 3 % 5) as u64));
            done(&mut ddl, change);
            over.store(true, Relaxed);
        });
        let right = done(&mut ddl, "select count(*) from t where c = 'c' and d = 4");
        assert_eq!(right[1], format!("row {}", written.load(Relaxed)));
        let wide = done(&mut ddl, "select * from t limit 1");
        let names = wide[0]
            .split(' ')
            .skip(1)
            .map(|c| c.split(':').next().unwrap());
        assert_eq!(names.collect::<Vec<_>>().join(" "), *columns);
        done(&mut ddl, "drop table t");
    }
}

/// A column that comes, and the count of the rows that do not have the value which its default gives.
const ADDED: [(&str, &str); 5] = [
    (
        "alter table t add c int not null default 5",
        "select count(*) from t where c is distinct from 5",
    ),
    (
        "alter table t add c text default repeat('x', 300)",
        "select count(*) from t where coalesce(length(c), 0) <> 300",
    ),
    (
        "alter table t add c serial unique",
        "select count(*) - count(distinct c) from t",
    ),
    (
        "alter table t add c int default (random() * 0)::int + 5 check (c = 5)",
        "select count(*) from t where coalesce(c, 0) <> 5",
    ),
    (
        "alter table t add c int default 5, drop b",
        "select count(*) from t where coalesce(c, 0) <> 5",
    ),
];

/// Whoever writes and reads beside an `ADD COLUMN` that commits, or is undone, meets rows with all
/// their values: those from before, those written meanwhile and those after.
pub fn every_row_has_an_added_column(mut all: Vec<Client>, with: &str, times: usize) {
    let mut ddl = all.pop().unwrap();
    for (c, level) in all.iter_mut().zip(LEVELS) {
        done(c, &format!("set default_transaction_isolation = '{level}'"));
    }
    let known = ["42703", "42P01", "40001", "40P01"];
    for (round, (add, wrong)) in (0..times).zip(ADDED.iter().cycle()) {
        done(
            &mut ddl,
            &format!("create table t (a int primary key, b int) {with}"),
        );
        done(
            &mut ddl,
            "insert into t select -i, 3 from generate_series(1, 300) i",
        );
        let (over, written) = (AtomicBool::new(false), AtomicUsize::new(300));
        std::thread::scope(|threads| {
            for (i, c) in all.iter_mut().enumerate() {
                let (over, written) = (&over, &written);
                threads.spawn(move || {
                    let mut n = 0;
                    while !over.load(Relaxed) {
                        n += 1;
                        let a = i * 1_000_000 + n;
                        for sql in [
                            format!("insert into t (a) values ({a})"),
                            format!("update t set a = a where a = {}", -(n as i64 % 300)),
                            (*wrong).to_owned(),
                            "begin".to_owned(),
                            "select count(*) from t where a < 0".to_owned(),
                            (*wrong).to_owned(),
                            "commit".to_owned(),
                        ] {
                            let answer = c.query(&sql);
                            if let Some(s) = state(&answer) {
                                assert!(known.contains(&s) || s == "25P02", "{sql}: {answer:?}");
                            } else if sql.starts_with("insert") {
                                written.fetch_add(1, Relaxed);
                            } else if sql == *wrong {
                                assert_eq!(answer[1], "row 0", "{add}");
                            } else if sql.starts_with("select") {
                                assert_eq!(answer[1], "row 300", "{add}");
                            }
                        }
                    }
                });
            }
            std::thread::sleep(std::time::Duration::from_millis((round / 5 % 5) as u64));
            for end in ["rollback", "commit"] {
                loop {
                    done(&mut ddl, "begin");
                    let answer = ddl.query(add);
                    match state(&answer) {
                        None => break,
                        Some(s) => assert!(["40001", "40P01"].contains(&s), "{answer:?}"),
                    }
                    done(&mut ddl, "rollback");
                }
                assert_eq!(done(&mut ddl, wrong)[1], "row 0", "{add}");
                done(&mut ddl, end);
            }
            over.store(true, Relaxed);
        });
        assert_eq!(done(&mut ddl, wrong)[1], "row 0", "{add}");
        let count = done(&mut ddl, "select count(*) from t");
        assert_eq!(count[1], format!("row {}", written.load(Relaxed)));
        done(&mut ddl, "drop table t");
    }
}
