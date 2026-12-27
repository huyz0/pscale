//! Statements that a driver prepares before each run, with plans that databases share.

use super::*;

fn common_hand_over(t: &Tenant, common: &Common, sql: &str) {
    let mut own = t.1.lock().unwrap();
    own.hand_over_prepared(common, &t.0.key, sql, &[SqlType::new(INT4)]);
}

/// A driver prepares `sql` and runs it once: how many rows its plan took the tables to give, and whether it is a common one.
fn anew(t: &Tenant, common: &Common, sql: &str, rows: (u64, u64)) -> (Vec<f64>, bool) {
    let (settings, env, types) = (Settings::default(), Env::default(), [SqlType::new(INT4)]);
    common_hand_over(t, common, sql);
    let own = { t.1.lock().unwrap().prepared(&t.0.key, sql, &types) };
    let mut p = match own {
        Some(own) => own.prepare(&env).unwrap(),
        None => {
            let found = common.prepare((&t.0.key, sql, &types), &t.1, &t.0.db, &env);
            found.unwrap().unwrap_or_else(|| new(&t.0, sql))
        }
    };
    if !p.stands(&t.0.db, &settings) {
        p.revalidate(&t.0.db, &settings, &env).unwrap();
    }
    if !common.keep_prepared(&t.0.key, &p, &t.1) {
        t.1.lock().unwrap().keep_prepared(&t.0.key, &p);
    }
    ended(&p, rows);
    let mut counted: Vec<f64> = { p.planned.learn().unwrap().parts().iter() }
        .filter(|p| p.piece.leaf)
        .map(|p| p.rows)
        .collect();
    counted.sort_by(f64::total_cmp);
    (counted, p.is_lent())
}

/// AC-807: so does one that a driver prepares before each run.
#[test]
fn what_is_prepared_anew_for_each_run_gets_a_better_plan_too() {
    let common = CommonRoom::new(ROOM).set();
    let sql = "select * from x, y where xa = ya and xb = $1 and yb = 2";
    let run = |t: &Tenant, rows| anew(t, &common, sql, rows);
    let [a, b, c] = [1, 2, 3].map(Tenant::new);
    for _ in 0..2 {
        assert_eq!(run(&a, (900, 7)).0, [5.0, 5.0]);
    }
    for _ in 0..10 {
        assert_eq!(run(&a, (900, 7)).0, [7.0, 900.0]);
    }
    for _ in 0..3 {
        run(&a, (900, 7));
    }
    assert_eq!(run(&a, (900, 7)), (vec![7.0, 900.0], true));
    assert_eq!(run(&b, (900, 7)), (vec![7.0, 900.0], true));
    assert_eq!(run(&c, (3, 900)), (vec![7.0, 900.0], true));
    for _ in 0..12 {
        assert_eq!(run(&c, (3, 900)), (vec![3.0, 900.0], false));
    }
    assert_eq!((a.own(), b.own(), c.own(), common.len()), (0, 0, 1, 1));
}

/// AC-807: and one that comes with other constants in its text each time, whose plans are nobody else's.
#[test]
fn what_is_prepared_with_constants_in_its_text_gets_a_better_plan_too() {
    let common = CommonRoom::new(ROOM).set();
    let sql = |n: i32| format!("select * from x, y where xa = ya and xb = $1 and yb = {n}");
    let [a, b] = [1, 2].map(Tenant::new);
    for n in 0..20 {
        let made_for = if n < 2 { [5.0, 5.0] } else { [7.0, 900.0] };
        let ran = anew(&a, &common, &sql(n), (900, 7));
        // The first is the one that became common.
        assert_eq!(ran, (made_for.to_vec(), n == 1), "{n}");
    }
    // None has shown its worth, as each ran once.
    assert_eq!(common.len(), 1);
    assert_eq!(anew(&b, &common, &sql(50), (5, 5)), (vec![5.0, 5.0], true));
}

/// What was learned of common plans takes of the room for the database's own.
#[test]
fn what_was_learned_counts_towards_the_databases_plans() {
    let common = CommonRoom::new(ROOM).set();
    let a = Tenant::new(1);
    a.run(&common, (900, 7));
    let learned = a.1.lock().unwrap().owed.bytes();
    assert!(learned > 0);
    let owed = a.1.lock().unwrap().owed.clone();
    let one = new(&a.0, "select 1");
    let holds = |budget: usize| {
        let mut own = PlanCache::new(budget);
        own.owed = owed.clone();
        own.keep_prepared(&a.0.key, &one);
        (own.len(), own.held)
    };
    let (_, bytes) = holds(1 << 20);
    assert_eq!(holds(learned + bytes), (1, bytes));
    assert_eq!(holds(learned + bytes - 1), (0, 0));
    common.read().all.keys().for_each(|id| owed.forget(*id));
    assert_eq!(owed.bytes(), 0);
}
