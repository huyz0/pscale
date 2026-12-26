//! `REFRESH MATERIALIZED VIEW` beside writers and readers.

#[path = "support/altered.rs"]
#[allow(dead_code)]
mod altered;
#[path = "support/client.rs"]
mod client;
#[path = "support/refreshed.rs"]
mod refreshed;
#[path = "support/server.rs"]
mod server;

use altered::{LEVELS, done, state};
use client::Client;
use pscale_gateway::Settings;

fn sessions(n: usize) -> (Vec<Client>, server::Running) {
    let server = server::start(Settings::default());
    let login = |_| Client::login(&server.addr, &[("database", "o")]).unwrap();
    ((0..n).map(login).collect(), server)
}

/// So few that a refresh deletes the old ones.
#[test]
fn no_refresh_of_few_rows_is_seen_in_part() {
    let (all, _server) = sessions(6);
    refreshed::no_refresh_is_seen_in_part(all, "", 200, 60);
}

/// So many that it puts the new ones elsewhere.
#[test]
fn no_refresh_of_many_rows_is_seen_in_part() {
    let (all, _server) = sessions(6);
    refreshed::no_refresh_is_seen_in_part(all, "", 1500, 25);
}

/// Who reads one snapshot sees the rows that were in it, or is refused, and a plan from when there were
/// rows is not used once there are none.
#[test]
fn an_older_snapshot_never_sees_other_rows() {
    let (mut all, _server) = sessions(2);
    let mut ddl = all.pop().unwrap();
    let mut c = all.pop().unwrap();
    done(&mut ddl, "create table u (a int primary key)");
    for rows in [10, 5000] {
        let fill = format!("insert into t select generate_series(1, {rows})");
        for level in &LEVELS[1..] {
            done(&mut ddl, "create table t (a int primary key)");
            done(&mut ddl, &fill);
            done(&mut ddl, "create materialized view m as select a from t");
            done(&mut ddl, "delete from t where a > 1");
            done(&mut c, "prepare p as select count(*) from m");
            assert_eq!(done(&mut c, "execute p")[1], format!("row {rows}"));
            done(&mut c, &format!("begin isolation level {level}"));
            done(&mut c, "select from u");
            done(&mut ddl, "refresh materialized view m");
            let answer = c.query("execute p");
            match rows {
                10 => assert_eq!(answer[1], "row 10", "{level}: {answer:?}"),
                _ => assert_eq!(state(&answer), Some("40001"), "{level}: {answer:?}"),
            }
            c.query("rollback");
            assert_eq!(done(&mut c, "execute p")[1], "row 1");
            done(&mut ddl, "refresh materialized view m with no data");
            let answer = c.query("execute p");
            assert_eq!(state(&answer), Some("55000"), "{level}: {answer:?}");
            done(&mut ddl, "refresh materialized view m");
            assert_eq!(done(&mut c, "execute p")[1], "row 1");
            done(&mut c, "deallocate p");
            done(&mut ddl, "drop table t cascade");
        }
    }
}
