//! Transactions that see through a snapshot of another one, as the connections of `pg_dump -j` do.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use client::Client;
use pscale_gateway::Settings;
use server::{Running, start};

fn served() -> (Running, impl Fn() -> Client) {
    let server = start(Settings::default());
    let addr = server.addr.clone();
    let login = move || Client::login(&addr, &[("database", "o")]).unwrap();
    (server, login)
}

/// The snapshot that `c`'s transaction exports.
fn export(c: &mut Client) -> String {
    let said = c.query("select pg_export_snapshot()");
    said[1].strip_prefix("row ").expect("a name").to_string()
}

fn import(c: &mut Client, modes: &str, id: &str) -> Vec<String> {
    c.query(&format!("begin isolation level {modes}"));
    c.query(&format!("set transaction snapshot '{id}'"))
}

const SUM: &str = "select count(*), sum(b) from t";

#[test]
fn another_transaction_sees_the_same() {
    let (_server, login) = served();
    let (mut a, mut b, mut c) = (login(), login(), login());
    c.query("create table t (a int primary key, b int)");
    c.query("insert into t select g, g from generate_series(1, 100) g");
    // At each level the exporter may have, and with writes of its own, which only it sees.
    for (level, own) in [
        ("repeatable read, read only", false),
        ("repeatable read", true),
        ("read committed", true),
        ("serializable", false),
    ] {
        a.query(&format!("begin isolation level {level}"));
        if own {
            a.query("insert into t values (1000, 1000)");
        }
        let id = export(&mut a);
        assert_eq!(export(&mut a).split('-').count(), 3);
        c.query("update t set b = b + 1 where a <= 50");
        c.query("insert into t values (0, 7)");
        c.query("delete from t where a = 100");
        c.query("create table later (a int)");
        c.query("insert into later values (1)");
        for modes in ["repeatable read", "repeatable read, read only"] {
            assert_eq!(
                import(&mut b, modes, &id),
                ["done SET", "ready T"],
                "{level}"
            );
            assert_eq!(b.query(SUM)[1], "row 100 | 5050", "{level}, {modes}");
            assert_eq!(b.query("select b from t where a = 1")[1], "row 1");
            // As in Postgres a new table is there, without its rows.
            assert_eq!(b.query("select count(*) from later")[1], "row 0");
            b.query("rollback");
        }
        // It may write, but not what was written since.
        import(&mut b, "repeatable read", &id);
        assert_eq!(
            b.query("update t set b = 0 where a = 60")[0],
            "done UPDATE 1"
        );
        let e = b.query("update t set b = 0 where a = 1");
        assert!(e[0].contains("| C 40001 |"), "{e:?}");
        b.query("rollback");
        // And hand it on.
        import(&mut b, "repeatable read", &id);
        assert_eq!(export(&mut b), id);
        b.query("rollback");
        a.query("rollback");
        c.query("update t set b = b - 1 where a between 1 and 50");
        c.query("delete from t where a = 0");
        c.query("insert into t values (100, 100)");
        c.query("drop table later");
    }
}

#[test]
fn a_snapshot_is_kept_while_its_transaction_reads_on() {
    let mut settings = pscale_store::Settings::default();
    settings.txn.fold_bytes = 16 << 10;
    let (store, cell) = server::over_cell(settings);
    let server = server::start_on(store, Settings::default());
    let login = || Client::login(&server.addr, &[("database", "o")]).unwrap();
    let (mut a, mut b, mut c, mut d) = (login(), login(), login(), login());
    c.query("create table t (a int primary key, b int, c text)");
    c.query("insert into t values (1, 1, '')");
    a.query("begin");
    let id = export(&mut a);
    d.query("begin isolation level repeatable read, read only");
    let read_only = export(&mut d);
    // Files are written, and merged, which leaves out what nobody may read any more.
    let mut n = 0;
    while n < 50 || cell.served()[1] < 5 {
        assert!(n < 20_000, "too few files: {:?}", cell.served());
        c.query("update t set b = b + 1, c = repeat('x', 2000)");
        n += 1;
    }
    // At READ COMMITTED each statement sees more.
    assert_eq!(a.query("select b from t")[1], format!("row {}", n + 1));
    assert_ne!(export(&mut a), id);
    import(&mut b, "repeatable read", &id);
    assert_eq!(b.query("select b from t")[1], "row 1");
    b.query("rollback");
    import(&mut b, "repeatable read, read only", &read_only);
    assert_eq!(b.query("select b from t")[1], "row 1");
    b.query("rollback");
    // Alone, a READ ONLY one does not keep in memory what one that writes looks for conflicts in.
    a.query("rollback");
    for _ in 0..50 {
        c.query("update t set b = b + 1, c = repeat('x', 2000)");
    }
    import(&mut b, "repeatable read, read only", &read_only);
    assert_eq!(b.query("select b from t")[1], "row 1");
    b.query("rollback");
    let e = import(&mut b, "repeatable read", &read_only);
    assert!(e[0].contains("| C 40001 |"), "{e:?}");
    b.query("rollback");
}

#[test]
fn a_failed_transaction_keeps_no_snapshot() {
    let mut settings = pscale_store::Settings::default();
    settings.txn.fold_bytes = 16 << 10;
    let (store, cell) = server::over_cell(settings);
    let server = server::start_on(store, Settings::default());
    let login = || Client::login(&server.addr, &[("database", "o")]).unwrap();
    let (mut a, mut b, mut c, mut d) = (login(), login(), login(), login());
    c.query("create table t (a int primary key, b int, c text)");
    c.query("insert into t values (1, 1, '')");
    // One in a savepoint has it still.
    a.query("begin");
    let gone = export(&mut a);
    a.query("select 1 / 0");
    c.query("update t set b = 2");
    d.query("begin");
    let kept = export(&mut d);
    d.query("savepoint a");
    d.query("select 1 / 0");
    let mut n = 0;
    while n < 50 || cell.served()[1] < 5 {
        assert!(n < 20_000, "too few files: {:?}", cell.served());
        c.query("update t set b = b + 1, c = repeat('x', 2000)");
        n += 1;
    }
    import(&mut b, "repeatable read, read only", &kept);
    assert_eq!(b.query("select b from t")[1], "row 2");
    b.query("rollback");
    let e = import(&mut b, "repeatable read, read only", &gone);
    assert!(e[0].contains("| C 40001 |"), "{e:?}");
}

#[test]
fn what_is_no_snapshot_of_this_database_is_refused() {
    let (_server, login) = served();
    let (mut a, mut b) = (login(), login());
    a.query("begin");
    let id = export(&mut a);
    let mut refused = |modes: &str, id: &str| {
        let said = import(&mut b, modes, id);
        b.query("rollback");
        said[0].clone()
    };
    let (db, rest) = id.split_once('-').unwrap();
    let other = format!("{:08X}-{rest}", u64::from_str_radix(db, 16).unwrap() + 1);
    assert_eq!(
        refused("repeatable read", &other),
        "error | S ERROR | C 0A000 | M cannot import a snapshot from a different database"
    );
    // Years from now.
    let late = format!("{db}-7{}", &rest[1..]);
    assert_eq!(
        refused("repeatable read", &late),
        format!("error | S ERROR | C 42704 | M snapshot \"{late}\" does not exist")
    );
    assert!(refused("serializable", &id).contains("| C 0A000 |"));
    assert!(refused("read committed", &id).contains("| C 0A000 |"));
}

#[test]
fn a_transaction_exports_only_so_many() {
    let (_server, login) = served();
    let mut a = login();
    a.query("begin");
    // One statement sees one.
    let said = a.query("select count(distinct pg_export_snapshot()) from generate_series(1, 5000)");
    assert_eq!(said[1], "row 1");
    for _ in 1..1024 {
        export(&mut a);
    }
    let e = a.query("select pg_export_snapshot()");
    assert!(e[1].contains("| C 54000 |"), "{e:?}");
    a.query("rollback");
    a.query("begin");
    export(&mut a);
}
