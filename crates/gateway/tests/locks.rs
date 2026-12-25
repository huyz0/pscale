//! Sessions that wait for the rows of `FOR UPDATE` and the like: what the rows that changed meanwhile
//! take, and that one that gives up is out of the way of those behind it.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use std::time::Duration;

use client::{Client, thousand};
use pscale_gateway::Settings;
use server::{Running, start};

const WAITS: Duration = Duration::from_millis(200);

fn login(server: &Running) -> Client {
    Client::login(&server.addr, &[("database", "o")]).unwrap()
}

/// Sends `sql`, which waits for a lock.
fn waits(c: &mut Client, sql: &str) {
    c.send(b'Q', &[sql.as_bytes(), &[0]].concat());
    assert!(!c.answers(WAITS), "{sql}");
}

/// Rows that changed while they were waited for are not held all at once, however long they are.
#[test]
fn long_rows_that_changed_are_not_held_all_at_once() {
    let server = start(Settings {
        query_memory: 4 << 20,
        ..Settings::default()
    });
    let (mut c, mut holder) = (login(&server), login(&server));
    thousand(&mut c, ", c text");
    for what in ["c", "a, length(c)"] {
        assert_eq!(c.query("update t set c = ''")[0], "done UPDATE 1000");
        holder.query("begin");
        let end = holder.query("update t set c = repeat('x', 20000)");
        assert_eq!(end[0], "done UPDATE 1000");
        waits(
            &mut c,
            &format!("select {what} from t order by a for update"),
        );
        holder.query("commit");
        let end = c.until_ready();
        let long = end
            .iter()
            .filter(|l| l.len() > 20000 || l.ends_with("| 20000"));
        assert_eq!(long.count(), 1000);
        assert_eq!(end[end.len() - 2], "done SELECT 1000");
    }
}

/// A session that is cancelled, or whose statement took too long, waits no more: the next has the row.
#[test]
fn one_that_gives_up_leaves_the_queue() {
    let server = start(Settings::default());
    let [mut holder, mut c, mut next] = [(); 3].map(|()| login(&server));
    holder.query("create table t (a int primary key)");
    holder.query("insert into t values (1)");
    let lock = "select a from t for update";
    for cancels in [true, false] {
        holder.query("begin");
        assert_eq!(holder.query(lock)[2], "done SELECT 1");
        if !cancels {
            c.query("set statement_timeout = '400ms'");
        }
        waits(&mut c, lock);
        waits(&mut next, lock);
        if cancels {
            c.cancel();
        }
        let end = c.until_ready();
        assert!(end.iter().any(|l| l.contains("| C 57014 |")), "{end:?}");
        assert!(!next.answers(WAITS), "the holder still has it");
        holder.query("commit");
        assert_eq!(next.until_ready()[2], "done SELECT 1");
    }
}
