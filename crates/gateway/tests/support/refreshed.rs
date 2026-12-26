//! `REFRESH MATERIALIZED VIEW` beside writers of its table and readers of it, against a server or a
//! cluster: nobody ever sees some rows of one refresh and some of another, none, or an index's old ones.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use super::altered::{LEVELS, done, state};
use super::client::Client;

/// Every statement by which it is refreshed, none of which leaves it otherwise.
const REFRESHES: [&[&str]; 5] = [
    &["refresh materialized view m"],
    &["refresh materialized view concurrently m"],
    &["begin", "refresh materialized view m", "rollback"],
    &[
        "begin",
        "refresh materialized view m with no data",
        "refresh materialized view m",
        "commit",
    ],
    &[
        "begin",
        "savepoint s",
        "refresh materialized view m",
        "rollback to s",
        "refresh materialized view concurrently m",
        "commit",
    ],
];

/// Questions with one answer whenever they are asked, by the rows and by either index.
fn questions(rows: usize) -> [(String, String); 3] {
    let all = format!("row {rows} | 0");
    [
        ("select count(*), sum(n) from m".into(), all.clone()),
        ("select count(*), sum(n) from m where k >= 0".into(), all),
        (
            "select count(*) from (select id from m order by id limit 5) x".into(),
            "row 5".into(),
        ),
    ]
}

/// Writers move amounts between the `rows` rows of a table, and give rows other keys; its sum and its
/// count stay. The last session refreshes `times` times, the two before it read.
pub fn no_refresh_is_seen_in_part(mut all: Vec<Client>, with: &str, rows: usize, times: usize) {
    let mut ddl = all.pop().unwrap();
    let mut see = [all.pop().unwrap(), all.pop().unwrap()];
    let table = format!("create table t (id int primary key, k int, n int) {with}");
    done(&mut ddl, &table);
    let fill = format!("insert into t select g, g % 50, 0 from generate_series(1, {rows}) g");
    done(&mut ddl, &fill);
    let view = format!("create materialized view m {with} as select id, k, n from t");
    done(&mut ddl, &view);
    done(&mut ddl, "create unique index on m (id)");
    done(&mut ddl, "create index on m (k, n)");
    let over = AtomicBool::new(false);
    let over = &over;
    std::thread::scope(|threads| {
        for (i, (c, level)) in all.iter_mut().zip(LEVELS).enumerate() {
            threads.spawn(move || {
                done(c, &format!("set default_transaction_isolation = '{level}'"));
                for n in 0.. {
                    if over.load(Relaxed) {
                        break;
                    }
                    // Amounts move in one half and keys change in the other: at READ COMMITTED who finds one
                    // of two rows gone writes the other alone, in Postgres too.
                    let half = rows / 2;
                    let (a, b) = (1 + (n * 7 + i) % half, 1 + (n * 11 + 3) % half);
                    let sql = match n % 3 {
                        0 if a != b => format!(
                            "update t set n = n + case id when {a} then 1 else -1 end where id in ({a}, {b}) \
                             and (select count(*) from t where id in ({a}, {b})) = 2"
                        ),
                        1 => format!("update t set k = {} where id = {a}", n % 50),
                        _ => {
                            let (a, new) = (a + half, (i + 1) * 1_000_000 + n);
                            format!(
                                "with gone as (delete from t where id = {a} returning k, n) \
                                 insert into t select {new}, k, n from gone"
                            )
                        }
                    };
                    let answer = c.query(&sql);
                    if let Some(state) = state(&answer) {
                        assert!(["40001", "40P01"].contains(&state), "{sql}: {answer:?}");
                    }
                }
            });
        }
        for (c, level) in see.iter_mut().zip(["read committed", "repeatable read"]) {
            threads.spawn(move || {
                let questions = questions(rows);
                while !over.load(Relaxed) {
                    done(c, &format!("begin isolation level {level}"));
                    for (sql, right) in &questions {
                        let answer = c.query(sql);
                        if state(&answer) == Some("40001") && level != LEVELS[0] {
                            break;
                        }
                        assert_eq!(answer.get(1), Some(right), "{sql}: {answer:?}");
                    }
                    c.query("rollback");
                }
            });
        }
        for n in 0..times {
            for sql in REFRESHES[n % REFRESHES.len()] {
                done(&mut ddl, sql);
            }
        }
        over.store(true, Relaxed);
    });
    done(&mut ddl, "refresh materialized view m");
    for (one, other) in [("m", "t"), ("t", "m")] {
        let sql = format!("select count(*) from (table {one} except all table {other}) x");
        assert_eq!(done(&mut ddl, &sql)[1], "row 0", "{sql}");
    }
}
