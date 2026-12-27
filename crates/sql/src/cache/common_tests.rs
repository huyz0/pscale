//! Plans that databases with one schema share. Each session here is one of another database.

use super::super::learned_tests::{Session, joined, made_for, scan, tell};
use super::super::{Hit, PlanCache, Prepared};
use super::*;
use crate::bind::Settings;
use crate::types::INT4;
use pscale_exec::scalar::eval::Env;
use pscale_exec::types::Datum;

#[path = "anew_tests.rs"]
mod anew;

const ROOM: usize = 4 << 20;

fn databases<const N: usize>() -> [Session; N] {
    std::array::from_fn(|n| {
        let mut s = Session::new();
        s.key.database = n as u64 + 1;
        s
    })
}

fn plan(s: &Session, common: &Common, sql: &str) -> Hit {
    let cache = std::sync::Mutex::new(PlanCache::new(0));
    plan_in(&cache, s, common, sql)
}

fn plan_in(cache: &Mutex<PlanCache>, s: &Session, common: &Common, sql: &str) -> Hit {
    let (settings, env) = (Settings::default(), Env::default());
    PlanCache::plan_shared((cache, Some(common)), &s.db, &settings, &s.key, sql, &env)
        .unwrap_or_else(|e| panic!("{sql}: {e:?}"))
}

fn is_one(a: &Hit, b: &Hit) -> bool {
    Arc::ptr_eq(&a.plan.generic.query, &b.plan.generic.query)
}

/// AC-804.
#[test]
fn a_statement_is_planned_once_for_all_databases() {
    let common = CommonRoom::new(ROOM).set();
    let [a, b] = databases();
    let own = Mutex::new(PlanCache::new(1 << 20));
    let first = plan_in(&own, &a, &common, "select xb from x where xa = 5");
    assert_eq!(first.params, [Datum::Int4(5)]);
    let other = plan_in(&own, &b, &common, "select xb from x where xa = 77");
    assert!(is_one(&first, &other));
    assert_eq!(other.params, [Datum::Int4(77)]);
    assert_eq!((common.len(), own.lock().unwrap().len()), (1, 0));

    // A string is another literal, and other words another statement.
    for sql in [
        "select xb from x where xa = '5'",
        "select xb from x where xb = 5",
    ] {
        assert!(!is_one(&first, &plan(&b, &common, sql)), "{sql}");
    }
    // So is all that a plan depends on but the database.
    let [mut c, mut d, mut e] = databases();
    c.key.role = 11;
    d.key.row_security = false;
    e.key.plan.indexscan = false;
    for s in [&c, &d, &e] {
        assert!(!is_one(
            &first,
            &plan(s, &common, "select xb from x where xa = 5")
        ));
    }
    assert_eq!(common.len(), 6);
}

fn prepared(s: &Session, common: &Common, sql: &str) -> Option<Prepared> {
    let types = [SqlType::new(INT4)];
    let own = Mutex::new(PlanCache::new(0));
    let found = common.prepare((&s.key, sql, &types), &own, &s.db, &Env::default());
    found.unwrap()
}

fn none() -> Mutex<PlanCache> {
    Mutex::new(PlanCache::new(0))
}

fn new(s: &Session, sql: &str) -> Prepared {
    let types = [SqlType::new(INT4)];
    let (settings, plan) = (Settings::default(), &s.key.plan);
    Prepared::new(&s.db, &settings, plan, sql, &types, &Env::default()).unwrap()
}

/// AC-804.
#[test]
fn a_prepared_statement_is_planned_once_for_all_databases() {
    let common = CommonRoom::new(ROOM).set();
    let [a, b] = databases();
    let sql = "select xb from x where xa = $1 and xb = 7";
    assert!(prepared(&a, &common, sql).is_none());
    assert!(common.keep_prepared(&a.key, &new(&a, sql), &none()));
    let other = "select xb from x where xa = $1 and xb = 9";
    assert!(common.has_prepared(&b.key, other, &[SqlType::new(INT4)]));
    let p = prepared(&b, &common, other).expect("it is there");
    assert_eq!((p.text(), p.params()), (other, &[SqlType::new(INT4)][..]));
    assert_eq!(p.program().unwrap().1, [Datum::Int4(9)]);
    assert!(p.is_lent() && p.stands(&b.db, &Settings::default()));
    // One for parameters of other types, or without one, is another.
    assert!(!common.has_prepared(&b.key, other, &[]));
    assert!(!common.has_prepared(&b.key, "select xb from x where xa = 1 and xb = 7", &[]));
    // What is lent is there already.
    assert!(common.keep_prepared(&b.key, &p, &none()));
    assert_eq!(common.len(), 1);
}

/// AC-805.
#[test]
fn a_common_plan_holds_no_constant() {
    let common = CommonRoom::new(ROOM).set();
    let [a] = databases();
    let sql = "select xb + 987654 from x where xa = 123456 and xb::text = 'secret'";
    plan(&a, &common, sql);
    assert!(common.keep_prepared(&a.key, &new(&a, &format!("{sql} and xb = $1")), &none()));
    assert_eq!(common.len(), 2);
    let kept = common.read();
    for one in kept.all.values() {
        let plan = match &one.plan {
            Of::Query(p) => format!("{p:?}"),
            Of::Prepared(p) => format!("{p:?}"),
        };
        for constant in ["987654", "123456", "secret"] {
            assert!(
                !one.words.contains(constant) && !plan.contains(constant),
                "{plan}"
            );
        }
        assert!(one.words.starts_with("select xb + ? from x where xa = ?"));
    }
    drop(kept);
    // Those that are part of a plan keep it out.
    for sql in ["select xb, xa from x order by 2", "select 1 -- why"] {
        let own = Mutex::new(PlanCache::new(1 << 20));
        plan_in(&own, &a, &common, sql);
        assert_eq!((common.len(), own.lock().unwrap().len()), (2, 1), "{sql}");
    }
}

/// A database with a cache of its own.
struct Tenant(Session, Mutex<PlanCache>);

impl Tenant {
    fn new(n: u64) -> Tenant {
        let mut s = Session::new();
        s.key.database = n;
        Tenant(s, Mutex::new(PlanCache::new(1 << 20)))
    }

    /// Runs a join whose filters keep so many rows.
    fn run(&self, common: &Common, rows: (u64, u64)) -> Hit {
        let sql = "select * from x, y where xa = ya and xb = 1 and yb = 2";
        self.run_sql(common, sql, rows)
    }

    fn run_sql(&self, common: &Common, sql: &str, rows: (u64, u64)) -> Hit {
        let hit = plan_in(&self.1, &self.0, common, sql);
        tell(&hit, |tables| match tables {
            [0] => scan(rows.0),
            [1] => scan(rows.1),
            _ => joined(rows.0.min(rows.1)),
        });
        hit
    }

    fn own(&self) -> usize {
        self.1.lock().unwrap().len()
    }
}

/// AC-807: guesses that are off for all are replaced by what the first one counts, and who has other counts has its own.
#[test]
fn who_has_other_counts_gets_a_plan_of_its_own() {
    let common = CommonRoom::new(ROOM).set();
    let [a, b, c] = [1, 2, 3].map(Tenant::new);
    assert_eq!(made_for(&a.run(&common, (900, 7)).plan), (5.0, 5.0));
    let own = a.run(&common, (900, 7));
    assert_eq!((made_for(&own.plan), a.own()), ((900.0, 7.0), 1));
    // It runs some times as it was meant to: from then on it is for all.
    for _ in 0..8 {
        assert_eq!(a.own(), 1);
        a.run(&common, (900, 7));
    }
    assert_eq!((a.own(), common.len()), (0, 1));
    for _ in 0..20 {
        assert!(is_one(&a.run(&common, (900, 7)), &own));
        assert!(is_one(&b.run(&common, (800, 9)), &own));
    }
    assert_eq!((a.own(), b.own()), (0, 0));
    assert!(!a.0.db.history().unwrap().is_empty());
    assert!(b.0.db.history().unwrap().is_empty(), "nothing to note");

    assert!(is_one(&c.run(&common, (3, 900)), &own));
    for _ in 0..20 {
        let other = c.run(&common, (3, 900));
        assert_eq!((made_for(&other.plan), c.own()), ((3.0, 900.0), 1));
        assert!(is_one(&b.run(&common, (900, 7)), &own));
    }
    assert_eq!(common.len(), 1);
}

/// AC-807: a plan that was counted for all goes on for them where only some constants of a database are off.
#[test]
fn constants_that_are_off_get_a_plan_beside_the_common_one() {
    let common = CommonRoom::new(ROOM).set();
    let [a, b] = [1, 2].map(Tenant::new);
    let run = |t: &Tenant, xb: i32, rows: (u64, u64)| {
        let sql = format!("select * from x, y where xa = ya and xb = {xb} and yb = 2");
        t.run_sql(&common, &sql, rows)
    };
    for _ in 0..10 {
        run(&a, 1, (900, 7));
    }
    assert_eq!((a.own(), common.len()), (0, 1));
    let all = run(&b, 1, (900, 7));
    assert!(all.is_common());
    // As off as they are, only these constants are.
    run(&b, 5, (2, 7));
    for _ in 0..5 {
        assert!(is_one(&run(&b, 1, (900, 7)), &all));
        assert_eq!(made_for(&run(&b, 5, (2, 7)).plan), (2.0, 7.0));
        assert_eq!(b.own(), 1);
    }
    // Once most are, it has another for all, and that of the one goes.
    for xb in 6..40 {
        assert!(run(&b, xb, (2, 7)).is_common() == (xb < 10), "{xb}");
    }
    let others = run(&b, 77, (2, 7));
    assert!(!others.is_common());
    assert_eq!(made_for(&others.plan), (2.0, 7.0));
    assert_eq!(made_for(&run(&b, 78, (2, 7)).plan), (2.0, 7.0));
    assert_eq!(b.own(), 1);
    assert!(is_one(&run(&a, 1, (900, 7)), &all));

    // One of its own that has another beside it stays its own.
    let c = Tenant::new(3);
    let none = CommonRoom::new(ROOM).set();
    let run = |xb: i32, rows: (u64, u64)| {
        let sql = format!("select * from x, y where xa = ya and xb = {xb} and yb = 2");
        c.run_sql(&none, &sql, rows)
    };
    for (xb, rows) in [(1, 900), (1, 900), (5, 2), (5, 2)] {
        run(xb, (rows, 7));
    }
    for _ in 0..20 {
        assert_eq!(made_for(&run(1, (900, 7)).plan), (900.0, 7.0));
        assert_eq!(c.own(), 2);
    }
}

/// A run of `p`, a join, whose filters keep so many rows, has ended.
fn ended(p: &Prepared, rows: (u64, u64)) {
    let learn = p.planned.learn().unwrap();
    let least = learn
        .parts()
        .iter()
        .flat_map(|p| &p.tables)
        .map(|t| t.0)
        .min();
    let gave: Vec<_> = { learn.parts().iter() }
        .map(|p| match &p.tables[..] {
            [t] if t.0 == least.unwrap() => scan(rows.0),
            [_] => scan(rows.1),
            _ => joined(rows.0.min(rows.1)),
        })
        .collect();
    let params: Arc<[Datum]> = [Datum::Int4(1), Datum::Int4(2)].into();
    let learner = p.learner().unwrap();
    learner
        .run(&params, Arc::new(|_| Some(1_000.0)))
        .ended(&gave);
}

/// AC-807, for a statement that was prepared.
#[test]
fn so_does_a_prepared_statement() {
    let common = CommonRoom::new(ROOM).set();
    let [a, b] = databases();
    let sql = "select * from x, y where xa = ya and xb = $1 and yb = 2";
    assert!(common.keep_prepared(&a.key, &new(&a, sql), &none()));
    let mut p = prepared(&b, &common, sql).unwrap();
    let (settings, env) = (Settings::default(), Env::default());
    ended(&p, (4, 6));
    assert!(p.stands(&b.db, &settings), "it is as it was thought");
    ended(&p, (900, 7));
    assert!(!p.stands(&b.db, &settings));
    p.revalidate(&b.db, &settings, &env).unwrap();
    assert!(!p.is_lent());
    assert_eq!(
        (p.text(), p.program().unwrap().1),
        (sql, &[Datum::Int4(2)][..])
    );
    let rows: Vec<f64> = p
        .planned
        .learn()
        .unwrap()
        .parts()
        .iter()
        .map(|p| p.rows)
        .collect();
    assert!(rows.contains(&900.0) && rows.contains(&7.0), "{rows:?}");

    // It ran well, so the next who prepares it has it from all.
    for _ in 0..8 {
        ended(&p, (900, 7));
    }
    let types = [SqlType::new(INT4)];
    let mut own = PlanCache::new(1 << 20);
    own.keep_prepared(&b.key, &p);
    own.hand_over_prepared(&common, &b.key, sql, &types);
    assert_eq!((own.len(), common.len()), (0, 1));
    let again = prepared(&a, &common, sql).unwrap();
    assert!(again.planned.learn().unwrap().is_counted());
}

/// AC-808.
#[test]
fn a_node_holds_no_more_than_its_room() {
    let one = {
        let room = CommonRoom::new(ROOM);
        let common = room.set();
        plan(&databases::<1>()[0], &common, "select xb + xa * 10 from x");
        room.held()
    };
    let room = CommonRoom::new(16 * one);
    let (first, second) = (room.set(), room.set());
    let text = |n: usize| {
        format!(
            "select xb {} from x",
            "+ xa * 10 ".repeat(1 + n % 3) + &" ".repeat(n)
        )
    };
    let [a] = databases();
    for n in 0..40 {
        plan(&a, &first, &text(n));
        assert!(room.held() <= 4 * one, "one database's quarter");
    }
    let few = first.len();
    assert!(few >= 2);
    for d in 0..40 {
        let mut s = Session::new();
        s.key.database = 10 + d;
        for n in 0..3 {
            let set = if d < 20 { &first } else { &second };
            plan(&s, set, &text((d * 3 + n) as usize));
            assert!(room.held() <= 16 * one);
        }
    }
    assert!(second.len() >= 4 && room.held() > 10 * one);
    drop(first);
    assert_eq!(room.held(), second.read().held);
    drop(second);
    assert_eq!(room.held(), 0);
    // No room, nothing common.
    let own = Mutex::new(PlanCache::new(1 << 20));
    let none = CommonRoom::new(0).set();
    plan_in(&own, &a, &none, &text(0));
    assert_eq!((none.len(), own.lock().unwrap().len()), (0, 1));
}

/// AC-808: what is not let in takes nobody's place.
#[test]
fn a_plan_that_is_refused_drives_none_out() {
    let text = |n: usize| format!("insert into x (xa) values (1){}", ", (1)".repeat(n));
    let one = {
        let room = CommonRoom::new(ROOM);
        let set = room.set();
        plan(&databases::<1>()[0], &set, &text(1));
        room.held()
    };
    let room = CommonRoom::new(12 * one);
    let (full, other) = (room.set(), room.set());
    let mut s = Session::new();
    for n in 0..40 {
        s.key.database = 100 + n as u64;
        plan(&s, &full, &(text(1) + &" ".repeat(n)));
    }
    let len = full.len();
    assert!(
        len >= 8 && room.held() + 2 * one > 12 * one,
        "{len} {} {one}",
        room.held()
    );
    s.key.database = 1;
    // Larger than a quarter of all, and then more than a quarter together.
    for _ in 0..5 {
        plan(&s, &other, &text(200));
        assert_eq!((full.len(), other.len()), (len, 0));
    }
    for n in 0..20 {
        plan(&s, &other, &(text(1) + &" ".repeat(n)));
    }
    let few = other.len();
    assert!((1..=3).contains(&few) && full.len() >= len - few, "{few}");
}

/// A plan that took the place of another is charged for itself alone.
#[test]
fn a_plan_made_again_takes_no_more_room() {
    let room = CommonRoom::new(ROOM);
    let common = room.set();
    let a = Tenant::new(1);
    a.run(&common, (900, 7));
    let guessed = room.held();
    for _ in 0..12 {
        a.run(&common, (900, 7));
    }
    assert!(common.read().all.values().all(|o| o.plan.is_counted()));
    assert!(room.held() < guessed * 5 / 4, "{} {guessed}", room.held());
}

/// AC-807: what a database learned of many plans leaves the newest.
#[test]
fn what_was_learned_last_is_kept() {
    let common = CommonRoom::new(ROOM).set();
    let a = Tenant::new(1);
    let sql = |n: usize| {
        format!(
            "select * from x, y where xa = ya and xb = 1 and yb = 2{}",
            " ".repeat(n)
        )
    };
    let plan = |n: usize| plan_in(&a.1, &a.0, &common, &sql(n));
    let mut hits: Vec<Hit> = (0..70).map(plan).collect();
    // The first plan is the last to be off.
    hits.rotate_left(1);
    for hit in &hits {
        tell(hit, |tables| match tables {
            [0] => scan(900),
            _ => scan(7),
        });
    }
    assert!(!plan(0).is_common());
}

/// AC-807: nor one that pairs all rows of two tables, unless one of them gives a row by its key.
#[test]
fn a_plan_of_pairs_stays_with_its_database() {
    let common = CommonRoom::new(ROOM).set();
    let [a] = databases();
    for (n, sql) in [
        (0, "select * from x, y"),
        (0, "select (select count(*) from x, y where xb = 1)"),
        (1, "select * from x, y where xa = ya"),
        (2, "select * from z, x where za = 7"),
    ] {
        plan(&a, &common, sql);
        assert_eq!(common.len(), n, "{sql}");
    }
}
