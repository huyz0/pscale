//! SQL sessions of clients at any node of three.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/cluster.rs"]
mod cluster;
#[path = "support/nodes.rs"]
mod nodes;
#[path = "../../gateway/tests/support/oracle.rs"]
mod oracle;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;
#[path = "../../gateway/tests/support/script.rs"]
#[allow(dead_code)]
mod script;
#[path = "../../gateway/tests/support/steady.rs"]
mod steady;

use std::cell::{Cell, RefCell};
use std::process::Command;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use client::Client;
use nodes::Nodes;

impl steady::Served for Nodes {
    fn led(&self) -> Vec<(u64, u64, u64)> {
        Nodes::led(self)
    }
}

/// Through a node that only passes it on, every recorded session is what it is at a server of one. Those
/// of `views_many` keep a core busy for long, which on a loaded machine can cost a leader its term.
#[test]
fn a_session_through_another_node_answers_as_postgres_does() {
    let n = AtomicU32::new(0);
    let of = oracle::Of {
        at_once: 4,
        without: &["views_many"],
        ..Default::default()
    };
    oracle::all_answer_as_recorded(&of, || {
        let name = format!("oracle{}", n.fetch_add(1, Ordering::Relaxed));
        let nodes = Nodes::three(&name);
        let other = nodes.other(nodes.leader());
        let made = nodes.client(other).query("create database o");
        assert_eq!(last(&made), "ready I");
        (nodes.address(other), nodes)
    });
}

/// A named statement, or the unnamed one.
fn parse(c: &mut Client, name: &str, sql: &str) {
    let body = [name.as_bytes(), &[0], sql.as_bytes(), &[0, 0, 0]].concat();
    c.send(b'P', &body);
}

fn execute(c: &mut Client, name: &str) {
    let body = [&[0], name.as_bytes(), &[0, 0, 0, 0, 0, 0, 0]].concat();
    c.send(b'B', &body);
    c.send(b'E', &[0; 5]);
}

fn sync(c: &mut Client) -> Vec<String> {
    c.send(b'S', &[]);
    c.until_ready()
}

fn code(answer: &[String]) -> &str {
    let e = answer.iter().find_map(|l| l.split_once("| C "));
    e.map_or("", |(_, rest)| &rest[..5])
}

fn last(answer: &[String]) -> &str {
    answer.last().unwrap()
}

/// The leader's process is gone at every step of a session.
#[test]
fn a_session_outlives_the_node_it_ran_on() {
    let mut nodes = Nodes::three("outlives");
    let leader = nodes.leader();
    let at = nodes.other(leader);
    let mut idle = nodes.client(at);
    idle.query("create table t (a int primary key)");
    idle.query("insert into t values (1), (2)");
    idle.query("create sequence q");
    assert_eq!(idle.query("select nextval('q')")[1], "row 1");
    idle.query("set statement_timeout = '77s'");
    idle.query("set my.own = 'x'");
    parse(&mut idle, "s", "select a from t where a = 2");
    parse(&mut idle, "", "select 5");
    assert_eq!(last(&sync(&mut idle)), "ready I");
    idle.query("prepare p (int) as select a from t where a = $1");
    idle.query("prepare q as select 1");
    idle.query("deallocate q");
    idle.query("declare h cursor with hold for select a from t");
    let mut block = nodes.client(at);
    for sql in [
        "set lock_timeout = 5",
        "begin",
        "set lock_timeout = 6",
        "set application_name = 'inside'",
        "insert into t values (3)",
    ] {
        let answer = block.query(sql);
        assert!(code(&answer).is_empty(), "{answer:?}");
    }
    parse(&mut block, "in", "select 7");
    assert_eq!(last(&sync(&mut block)), "ready T");
    let mut undone = nodes.client(at);
    undone.query("begin; insert into t values (4)");
    let mut failed = nodes.client(at);
    failed.query("begin");
    assert_eq!(code(&failed.query("select 1 / 0")), "22012");
    // Waits for the row of the block above, and two more messages behind it.
    let mut busy = nodes.client(at);
    busy.send(b'Q', b"insert into t values (3)\0");
    busy.send(b'Q', b"insert into t values (5)\0");
    execute(&mut busy, "");
    let mut batch = nodes.client(at);
    parse(&mut batch, "", "insert into t values (4)");
    execute(&mut batch, "");
    std::thread::sleep(Duration::from_millis(300));

    nodes.stop(leader);
    // Under way: it may have been done, and is not done again.
    for _ in 0..2 {
        let answer = busy.until_ready();
        assert_eq!((code(&answer), last(&answer)), ("08007", "ready I"));
    }
    let answer = sync(&mut busy);
    assert_eq!((code(&answer), last(&answer)), ("08007", "ready I"));
    let answer = sync(&mut batch);
    assert_eq!((code(&answer), last(&answer)), ("08007", "ready I"));
    // Idle: nothing happened.
    assert_eq!(idle.query("show statement_timeout")[1], "row 77s");
    assert_eq!(idle.query("show my.own")[1], "row x");
    // But for what it took of sequences, which goes on after the stretch the log had.
    assert_eq!(code(&idle.query("select currval('q')")), "55000");
    assert_eq!(idle.query("select nextval('q')")[1], "row 34");
    execute(&mut idle, "s");
    let answer = sync(&mut idle);
    assert!(answer.contains(&"row 2".into()), "{answer:?}");
    assert_eq!(idle.query("execute p (2)")[1], "row 2");
    assert_eq!(idle.query("execute p (1)")[1], "row 1");
    execute(&mut idle, "s");
    assert_eq!(last(&sync(&mut idle)), "ready I");
    assert_eq!(idle.query("execute s")[1], "row 2");
    assert_eq!(code(&idle.query("prepare p as select 1")), "42P05");
    assert_eq!(code(&idle.query("execute q")), "26000");
    // The rows that a cursor held are gone with the node that had them.
    assert_eq!(code(&idle.query("fetch h")), "34000");
    // In a block: lost as if another transaction had been in its way.
    let answer = block.query("select a from t");
    assert_eq!((code(&answer), last(&answer)), ("40001", "ready E"));
    // The client is told that what it was told in the block holds no longer.
    assert!(answer.contains(&"parameter application_name=".into()));
    assert_eq!(code(&block.query("select 1")), "25P02");
    assert_eq!(last(&block.query("rollback")), "ready I");
    assert_eq!(block.query("show lock_timeout")[1], "row 5ms");
    execute(&mut block, "in");
    assert!(sync(&mut block).contains(&"row 7".into()));
    let answer = undone.query("rollback");
    assert_eq!((&*answer[0], last(&answer)), ("done ROLLBACK", "ready I"));
    assert_eq!(code(&failed.query("select 1")), "25P02");
    assert_eq!(failed.query("commit"), ["done ROLLBACK", "ready I"]);
    let rows = idle.query("select a from t order by a");
    assert_eq!(rows[1..], ["row 1", "row 2", "done SELECT 2", "ready I"]);
}

/// Nodes of which a session under test stops one.
struct Losing(Rc<RefCell<Option<Nodes>>>);

impl steady::Served for Losing {
    fn led(&self) -> Vec<(u64, u64, u64)> {
        self.0.borrow().as_ref().unwrap().led()
    }
}

/// What recorded sessions go by on a busy machine: the server's own words for a lost leader, and that another leads
/// now, have them run once more, and that run counts. So it is where only `group` is lost, in which a part of the
/// transaction lies.
fn runs_once_more_without_the_leader_of(group: u64) {
    let now = Rc::new(RefCell::new(None));
    let started = Cell::new(0);
    let start = || {
        started.set(started.get() + 1);
        let nodes = Nodes::spread(&format!("losing{group}{}", started.get()));
        let stops = [nodes.leader(), nodes.leader_of(group)];
        let at = nodes.up.keys().find(|n| !stops.contains(n)).unwrap();
        let address = nodes.address(*at);
        now.replace(Some(nodes));
        (address, Losing(Rc::clone(&now)))
    };
    let sessions = |address: &str| {
        let mut c = Client::login(address, &[("database", "o")]).unwrap();
        for t in ["t0", "t1", "t2"] {
            c.query(&format!("create table {t} (a int primary key)"));
        }
        c.query("begin; insert into t0 values (1); insert into t1 values (1); insert into t2 values (1)");
        if started.get() == 1 {
            let mut nodes = now.borrow_mut();
            let nodes = nodes.as_mut().unwrap();
            nodes.stop(nodes.leader_of(group));
        }
        let answer = c.query("select t0.a + t1.a + t2.a from t0, t1, t2");
        steady::Ran {
            of: started.get(),
            left: answer.iter().any(|l| steady::is_left(l)),
            wrong: match answer[1] == "row 3" {
                true => String::new(),
                false => answer.join("\n"),
            },
        }
    };
    let ran = steady::run("losing", start, sessions);
    assert_eq!(ran, (2, String::new()));
}

#[test]
fn recorded_sessions_run_once_more_if_their_leader_is_lost() {
    runs_once_more_without_the_leader_of(1);
}

#[test]
fn recorded_sessions_run_once_more_if_the_leader_of_a_part_is_lost() {
    runs_once_more_without_the_leader_of(2);
    runs_once_more_without_the_leader_of(3);
}

/// Cancels find the session, and its locks end with its client.
#[test]
fn a_cancel_and_a_lock_go_wherever_the_session_runs() {
    let nodes = Nodes::three("cancel");
    let leader = nodes.leader();
    let at = nodes.other(leader);
    let mut a = nodes.client(at);
    a.query("create table t (a int primary key)");
    a.query("begin; insert into t values (1)");
    let mut b = nodes.client(leader);
    b.send(b'Q', b"insert into t values (1)\0");
    std::thread::sleep(Duration::from_millis(200));
    for n in 1..=3 {
        b.cancel_at(&nodes.address(n));
        let answer = b.until_ready();
        assert_eq!((code(&answer), last(&answer)), ("57014", "ready I"));
        b.send(b'Q', b"insert into t values (1)\0");
        std::thread::sleep(Duration::from_millis(200));
    }
    // Its transaction ends with its connection.
    drop(a);
    assert_eq!(b.until_ready(), ["done INSERT 0 1", "ready I"]);
}

/// The node that runs a query knows that it does, and so leaves it a core, not the one its client
/// reached.
#[test]
fn a_session_counts_where_it_runs() {
    let nodes = Nodes::three("counts");
    let leader = nodes.leader();
    let other = nodes.other(leader);
    let mut c = nodes.client(other);
    let long = "select count(*) from generate_series(1, 100000) a, generate_series(1, 100000) b where a + b < 0";
    c.send(b'Q', format!("{long}\0").as_bytes());
    let at_work = |n| nodes.up[&n].0.at_work();
    let times = |n| {
        let looks = (0..50).filter(|_| {
            std::thread::sleep(Duration::from_millis(2));
            at_work(n) > 0
        });
        looks.count()
    };
    // Before the query runs its session waits now and then, as while the database is opened.
    let start = Instant::now();
    while times(leader) < 50 {
        assert!(start.elapsed().as_secs() < 30);
    }
    assert!(times(other) < 25);
    c.cancel_at(&nodes.address(other));
    assert_eq!(code(&c.until_ready()), "57014");
    let start = Instant::now();
    while at_work(leader) > 0 {
        assert!(start.elapsed().as_secs() < 30);
    }
}

/// Makes databases and tables, two rows in each table, through one node after the other until told to
/// stop; returns the numbers of those acknowledged.
fn make(addresses: &Mutex<[String; 3]>, w: usize, stop: &AtomicBool) -> [Vec<usize>; 2] {
    let (mut databases, mut tables) = (Vec::new(), Vec::new());
    let mut n = (w..).step_by(3);
    while !stop.load(Ordering::Relaxed) {
        let i = n.next().unwrap();
        let address = addresses.lock().unwrap()[(i / 3 + w) % 3].clone();
        // The node may stop at any time.
        let login = || Client::login(&address, &[("database", "postgres")]);
        let Ok(Ok(mut c)) = std::panic::catch_unwind(login) else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        for i in n.by_ref().take(5) {
            if c.query(&format!("create database d{i}"))[0] == "done CREATE DATABASE" {
                databases.push(i);
            }
            c.query(&format!("create table t{i} (a int)"));
            let insert = format!("insert into t{i} values ({i}), ({i})");
            if c.query(&insert)[0] == "done INSERT 0 2" {
                tables.push(i);
            }
        }
    }
    [databases, tables]
}

/// Made through every node at once while the leader changes, no two databases or tables share an
/// id, nor two rows without a primary key: each holds its own rows and no others.
#[test]
fn what_is_made_through_all_nodes_is_apart() {
    let mut nodes = Nodes::three("apart");
    drop(nodes.client(1));
    let addresses = Mutex::new([1, 2, 3].map(|n| nodes.address(n)));
    let stop = AtomicBool::new(false);
    let made = std::thread::scope(|s| {
        let work = |w| make(&addresses, w, &stop);
        let workers = [0, 1, 2].map(|w| s.spawn(move || work(w)));
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(600));
            let leader = nodes.leader();
            nodes.stop(leader);
            nodes.leader();
            nodes.start(leader);
            addresses.lock().unwrap()[leader as usize - 1] = nodes.address(leader);
        }
        std::thread::sleep(Duration::from_millis(600));
        stop.store(true, Ordering::Relaxed);
        workers.map(|w| w.join().unwrap())
    });
    let [databases, tables] = [0, 1].map(|k| made.iter().flat_map(|m| &m[k]).collect::<Vec<_>>());
    assert!(tables.len() > 30 && databases.len() > 30, "{made:?}");
    let leader = nodes.leader();
    let mut c = nodes.client(leader);
    for i in &tables {
        let rows = c.query(&format!("select a from t{i}"));
        assert_eq!(rows[1..3], [format!("row {i}"), format!("row {i}")], "{i}");
        assert_eq!(rows.len(), 5, "{i}: {rows:?}");
    }
    let address = nodes.address(leader);
    let of = |i: &usize| Client::login(&address, &[("database", &format!("d{i}"))]).unwrap();
    for i in &databases {
        let mut c = of(i);
        assert_eq!(
            c.query("create table t (a int)")[0],
            "done CREATE TABLE",
            "{i}"
        );
        c.query(&format!("insert into t values ({i})"));
    }
    for i in &databases {
        let rows = of(i).query("select a from t");
        assert_eq!(
            rows[1..],
            [format!("row {i}"), "done SELECT 1".into(), "ready I".into()]
        );
    }
}

/// A database that is whole on the node its client is connected to is served as by a node alone: by a
/// thread that waits for this client only. One whose client is elsewhere is passed on by the shared ones.
#[test]
fn a_busy_session_where_its_database_is_has_a_thread_of_its_own() {
    let nodes = Nodes::three("own-threads");
    let (leader, mut c) = nodes.login();
    c.query("create table t (a int primary key)");
    c.query("insert into t values (1)");
    let own = |n: u64| nodes.up[&n].0.own_threads();
    let busy = |c: &mut Client, done: &dyn Fn() -> bool| {
        (0..20_000).any(|_| {
            assert_eq!(c.query("select a from t")[1], "row 1");
            done()
        })
    };
    assert!(busy(&mut c, &|| own(leader) == 1));
    // It writes from the shared threads, and has its own again once it only reads.
    let gave_back = (2..30).any(|n| {
        let done = c.query(&format!("insert into t values ({n})"));
        assert_eq!(done[0], "done INSERT 0 1");
        own(leader) == 0
    });
    assert!(gave_back);
    c.query("delete from t where a > 1");
    assert!(busy(&mut c, &|| own(leader) == 1));
    drop(c);
    let other = nodes.other(leader);
    let mut c = nodes.client(other);
    for _ in 0..300 {
        c.query("select a from t");
        assert_eq!(own(other), 0);
    }
}

/// Clients that list several nodes find the one that serves their database, if they ask to be nowhere else.
#[test]
fn psql_finds_the_node_that_serves_its_database() {
    let nodes = Nodes::three("direct");
    // Its first leader has made the database once somebody is let in.
    let (leader, _) = nodes.login();
    let ports = |all: &[u64]| -> Vec<String> {
        let port = |n: &u64| nodes.address(*n).rsplit_once(':').unwrap().1.to_owned();
        all.iter().map(port).collect()
    };
    let others: Vec<u64> = (1..=3).filter(|n| *n != leader).collect();
    let psql = |at: &[String], database: &str, options: &str| {
        let out = Command::new("psql")
            .args(["-X", "-A", "-t", "-c", "select 1", "-c", "\\echo :PORT"])
            .envs([("PGHOST", "127.0.0.1"), ("PGPORT", &at.join(","))])
            .env("PGHOST", vec!["127.0.0.1"; at.len()].join(","))
            .envs([("PGUSER", "postgres"), ("PGDATABASE", database)])
            .envs([("PGPASSWORD", "secret"), ("PGOPTIONS", options)])
            .output()
            .unwrap();
        let text = |b| String::from_utf8(b).unwrap();
        (text(out.stdout), text(out.stderr))
    };
    let direct = "-c pscale.direct=on";
    let at = ports(&[others[0], others[1], leader]);
    let (said, errors) = psql(&at, "postgres", direct);
    assert_eq!(said, format!("1\n{}\n", at[2]), "{errors}");
    for options in ["", "-c pscale.direct=off"] {
        let (said, _) = psql(&at, "postgres", options);
        assert_eq!(said, format!("1\n{}\n", at[0]), "passed on by the first");
    }
    let (said, errors) = psql(&at[..2], "postgres", direct);
    assert_eq!(said, "");
    assert!(
        errors.contains("this node does not serve the database"),
        "{errors}"
    );
    // One that nobody has is refused as ever.
    let (_, errors) = psql(&at[..1], "none", direct);
    assert!(
        errors.contains("database \"none\" does not exist"),
        "{errors}"
    );
}
