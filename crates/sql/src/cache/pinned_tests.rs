//! Plans for some constants alone, beside one for all others: which is found, which go when one is made
//! again, and how many there are.

use super::learned_tests::{Session, joined, made_for, same, scan, tell, tell_prepared};
use super::tests::env;
use super::*;

/// `x` is large for all constants but `xb = 2`, and `y` small for all but `yb = 9`.
fn three(s: &mut Session) -> [Arc<Cached>; 3] {
    s.run((1, 1), (900, 7));
    let shared = s.run((1, 1), (900, 7));
    s.run((2, 1), (1, 7));
    let own = s.run((2, 1), (1, 7));
    s.run((2, 9), (1, 800));
    let both = s.run((2, 9), (1, 800));
    assert_eq!(made_for(&own), (1.0, 7.0));
    assert_eq!(made_for(&both), (1.0, 800.0));
    [shared, own, both]
}

#[test]
fn a_plan_for_some_constants_is_made_again_for_them_alone() {
    let mut s = Session::new();
    let [shared, own, both] = three(&mut s);
    // `xb = 2` keeps many rows now: nothing else of its plan can be off.
    let mut new = Arc::clone(&own);
    for _ in 0..8 {
        new = s.run((2, 1), (850, 7));
    }
    assert!(!same(&new, &own));
    assert_eq!(made_for(&new), (850.0, 7.0));
    for _ in 0..2 {
        assert!(same(&s.run((1, 1), (900, 7)), &shared));
        assert!(same(&s.run((1, 9), (900, 8)), &shared));
        assert!(same(&s.run((2, 5), (850, 7)), &new));
        assert!(same(&s.plan(&sql(2, 9)).plan, &both));
    }
    assert_eq!(s.cache.len(), 3);
}

fn sql(b: i32, c: i32) -> String {
    format!("select * from x, y where xa = ya and xb = {b} and yb = {c}")
}

#[test]
fn the_plan_for_all_is_made_again_once_most_are_unlike_it_and_the_others_go() {
    let mut s = Session::new();
    s.run((0, 1), (900, 7));
    let shared = s.run((0, 1), (900, 7));
    for b in 1..5 {
        s.run((b, 1), (1, 7));
        assert_eq!(made_for(&s.run((b, 1), (1, 7))), (1.0, 7.0), "{b}");
    }
    assert_eq!(s.cache.len(), 5);
    // A fifth has no room. What is counted of it is what others are to be expected to keep, in the end.
    let mut last = Arc::clone(&shared);
    for b in 5..15 {
        last = s.run((b, 1), (1, 7));
        if !same(&last, &shared) {
            break;
        }
        assert_eq!(s.cache.len(), 5);
    }
    assert_eq!(made_for(&last), (1.0, 7.0));
    assert_eq!(s.cache.len(), 1);
    // There is room again.
    s.run((0, 1), (900, 7));
    let own = s.run((0, 1), (900, 7));
    assert_eq!(made_for(&own), (900.0, 7.0));
    assert!(same(&s.run((3, 1), (1, 7)), &last));
}

/// Runs `sql` where `x` reads so many rows.
fn read(s: &mut Session, sql: &str, read: u64) -> Arc<Cached> {
    let hit = s.plan(sql);
    tell(&hit, |tables| match tables {
        [0] => Some(pscale_exec::ops::Gave {
            read: Some(read),
            ..scan(900).unwrap()
        }),
        [1] => scan(7),
        _ => joined(7),
    });
    hit.plan
}

#[test]
fn a_statement_without_a_template_goes_back_in_place() {
    let mut s = Session::new();
    s.key.standard_conforming_strings = false;
    let settings = Settings {
        standard_conforming_strings: false,
        ..Settings::default()
    };
    let mut run = |of| {
        let hit = s.cache.plan(&s.db, &settings, &s.key, &sql(1, 1), &env());
        let hit = hit.unwrap();
        tell(&hit, |tables| match tables {
            [0] => Some(pscale_exec::ops::Gave {
                read: Some(of),
                ..scan(900).unwrap()
            }),
            [1] => scan(7),
            _ => joined(7),
        });
        hit.plan
    };
    let first = run(1_000);
    let second = run(90_000);
    assert!(!same(&first, &second));
    for _ in 0..9 {
        run(90_000);
    }
    let back = run(1_000);
    assert!(Arc::ptr_eq(&back.generic.query, &first.generic.query));
    assert!(same(&run(1_000), &back));
    assert_eq!(s.cache.len(), 1);
}

#[test]
fn a_plan_that_does_a_little_more_stays() {
    // 1.05 times 60,000 rows' work, and then what is not worth going back for beside a small one.
    for (before, after) in [(60_000, 63_000), (1_000, 1_800)] {
        let mut s = Session::new();
        read(&mut s, &sql(1, 1), before);
        let second = read(&mut s, &sql(1, 1), after);
        for _ in 0..200 {
            assert!(same(&read(&mut s, &sql(1, 1), after), &second));
        }
        // The trial is over, and the plan before is gone.
        for _ in 0..20 {
            assert!(same(&read(&mut s, &sql(1, 1), 90 * before), &second));
        }
    }
}

#[test]
fn a_trial_ends_whoever_runs() {
    let mut s = Session::new();
    read(&mut s, &sql(1, 1), 1_000);
    let second = read(&mut s, &sql(1, 1), 1_000);
    for _ in 0..128 {
        assert!(same(&read(&mut s, &sql(3, 1), 90_000), &second));
    }
    for _ in 0..20 {
        assert!(same(&read(&mut s, &sql(1, 1), 90_000), &second));
    }
}

#[test]
fn nobody_goes_back_alone_once_four_have_their_own() {
    for own in [3, 4] {
        let mut s = Session::new();
        s.run((9, 1), (900, 7));
        let shared = s.run((9, 1), (900, 7));
        for b in 0..own {
            s.run((b, 1), (1, 7));
            s.run((b, 1), (1, 7));
        }
        for _ in 0..20 {
            read(&mut s, &sql(9, 1), 90_000);
        }
        let now = read(&mut s, &sql(9, 1), 90_000);
        assert_eq!(same(&now, &shared), own == 4, "{own}");
    }
}

#[test]
fn a_plan_for_the_same_constants_is_kept_once() {
    let mut s = Session::new();
    let hit = s.plan(&sql(1, 1));
    // As if another session had planned it at the same time.
    let (kh, text) = (s.key.hash(), sql(1, 1));
    let hashes = (kh, text_hash(&text, kh));
    let key = s.key.clone();
    let insert = |s: &mut Session| {
        let plan = Arc::clone(&hit.plan);
        s.cache
            .insert(&key, hashes, &text, None, plan, (None, false));
    };
    insert(&mut s);
    assert_eq!(s.cache.len(), 1);
}

#[test]
fn each_change_of_a_plan_needs_a_count_twice_as_far_off() {
    let db = crate::feedback::shape_tests::Counting::new();
    let (settings, env) = (Settings::default(), env());
    let plan = PlanSettings::default();
    let mut p = Prepared::new(&db, &settings, &plan, &sql(1, 2), &[], &env).unwrap();
    let first = p.bytes();
    // The rows told in turn, until they are the most common, and those that the plan is made for then: from
    // 5 guessed four times as many are off, then eight times, sixteen, thirty-two.
    for (rows, made_for) in [
        (39, 5),
        (40, 40),
        (310, 40),
        (320, 320),
        (21, 320),
        (20, 20),
        (630, 20),
    ] {
        for _ in 0..6 {
            tell_prepared(&p, rows);
            p.revalidate(&db, &settings, &env).unwrap();
        }
        let of = p.planned.learn().map(|l| l.parts()[0].rows.round() as u64);
        assert_eq!(of, Some(made_for), "{rows}");
        // Of those before it keeps one.
        assert!(p.bytes() < 3 * first, "{} {first}", p.bytes());
    }
}

#[test]
fn what_a_plan_keeps_of_the_one_before_is_counted_once() {
    let mut s = Session::new();
    let first = s.run((1, 1), (900, 7));
    let second = s.run((1, 1), (900, 7));
    let (a, b) = (first.generic.bytes, second.generic.bytes);
    assert!(b > a + a / 2 && b < 3 * a, "{a} {b}");
    // `y` keeps many now, and with that the plan is made again.
    let mut last = Arc::clone(&second);
    for c in 2..12 {
        last = s.run((1, c), (900, 800));
    }
    let c = last.generic.bytes;
    assert!(c < 3 * a, "{a} {c}");
}

#[test]
fn histories_are_the_same_only_as_themselves() {
    let (a, b) = (Session::new().db.history, Session::new().db.history);
    assert!(*a == *a && *a != *b);
    assert!(crate::MemCatalog::new().history().is_none());
}

#[test]
fn a_plan_made_again_is_still_beside_those_for_more_constants() {
    let mut s = Session::new();
    // The last constant is in no piece.
    let mut run = |(b, c, d): (i32, i32, i32), rows: (u64, u64)| {
        let sql = format!("select xa + {d} from x, y where xa = ya and xb = {b} and yb = {c}");
        let hit = s.plan(&sql);
        tell(&hit, |tables| match tables {
            [0] => scan(rows.0),
            [1] => scan(rows.1),
            _ => joined(rows.0.min(rows.1)),
        });
        hit.plan
    };
    for (constants, rows) in [
        ((1, 1, 0), (900, 7)),
        ((2, 1, 0), (1, 7)),
        ((2, 9, 0), (1, 800)),
    ] {
        run(constants, rows);
        run(constants, rows);
    }
    let both = run((2, 9, 5), (1, 800));
    assert_eq!(made_for(&both), (1.0, 800.0));
    let own = run((2, 1, 5), (1, 7));
    let mut new = Arc::clone(&own);
    for _ in 0..8 {
        new = run((2, 1, 0), (850, 7));
    }
    assert!(!same(&new, &own));
    assert!(same(&run((2, 9, 6), (1, 800)), &both));
    assert!(same(&run((2, 1, 6), (850, 7)), &new));
}

#[test]
fn a_few_unlike_the_others_change_nothing_once_four_have_their_own() {
    let mut s = Session::new();
    s.run((0, 1), (900, 7));
    let shared = s.run((0, 1), (900, 7));
    for b in 1..5 {
        s.run((b, 1), (1, 7));
        s.run((b, 1), (1, 7));
    }
    for b in 5..20 {
        for c in 20..26 {
            assert!(same(&s.run((c, 1), (900, 7)), &shared));
        }
        for _ in 0..2 {
            assert!(same(&s.run((b, 1), (1, 7)), &shared), "{b}");
        }
    }
    assert_eq!(s.cache.len(), 5);
}

#[test]
fn plans_beside_a_plan_for_some_constants_count_too() {
    let mut s = Session::new();
    three(&mut s);
    for c in 10..30 {
        s.run((2, c), (1, 800));
        s.run((2, c), (1, 800));
    }
    assert!(s.cache.len() <= 5, "{}", s.cache.len());
}

#[test]
fn the_best_plan_so_far_is_the_one_to_go_back_to() {
    // What the runs of three plans read of a table; the third is too dear.
    for (reads, best) in [([1_000, 9_000], 0), ([9_000, 1_000], 1)] {
        let db = crate::feedback::shape_tests::Counting::new();
        let (settings, env) = (Settings::default(), env());
        let plan = PlanSettings::default();
        let mut p = Prepared::new(&db, &settings, &plan, &sql(1, 2), &[], &env).unwrap();
        let mut plans = Vec::new();
        for (rows, read) in [(100, reads[0]), (900, reads[1])] {
            plans.push(Arc::clone(&p.planned.plan.as_ref().unwrap().query));
            // As often as it takes for the rows to be the usual ones.
            while Arc::ptr_eq(
                &p.planned.plan.as_ref().unwrap().query,
                plans.last().unwrap(),
            ) {
                tell_read(&p, rows, read);
                p.revalidate(&db, &settings, &env).unwrap();
            }
        }
        for _ in 0..8 {
            if p.planned.learn().is_some() {
                tell_read(&p, 900, 900_000);
                p.revalidate(&db, &settings, &env).unwrap();
            }
        }
        assert!(p.planned.learn().is_none(), "it went back");
        let now = &p.planned.plan.as_ref().unwrap().query;
        assert!(Arc::ptr_eq(now, &plans[best]), "{reads:?}");
    }
}

/// Ends a run of `p` whose scans kept `rows` of so many read.
fn tell_read(p: &Prepared, rows: u64, read: u64) {
    let learn = p.planned.learn().expect("it learns");
    let gave = |p: &crate::feedback::Part| match p.tables.len() {
        1 => Some(pscale_exec::ops::Gave {
            read: Some(read),
            ..scan(rows).unwrap()
        }),
        _ => joined(rows),
    };
    let gave: Vec<_> = learn.parts().iter().map(gave).collect();
    let literals = p.program().unwrap().1.to_vec();
    let run = learn.run(&literals.into(), Arc::new(|_| Some(1_000.0)));
    run.ended(&gave);
}

#[test]
fn a_changed_table_goes_before_a_better_plan() {
    let mut db = crate::feedback::shape_tests::Counting::new();
    let (settings, env) = (Settings::default(), env());
    let plan = PlanSettings::default();
    let mut p = Prepared::new(&db, &settings, &plan, &sql(1, 2), &[], &env).unwrap();
    tell_prepared(&p, 900);
    assert!(p.is_valid(&db, &settings));
    db.of.drop_table("public", "x");
    let ddl = "create table x (xa int4 primary key, xb int4, other int4)";
    db.of.apply_ddl(ddl).unwrap();
    assert!(!p.is_valid(&db, &settings));
    let e = p.revalidate(&db, &settings, &env).unwrap_err();
    assert_eq!(e.code.as_str(), "0A000");
}

#[test]
fn a_parameter_of_the_statement_has_no_counts_of_its_own() {
    let db = crate::feedback::shape_tests::Counting::new();
    let (settings, env) = (Settings::default(), env());
    let types = [crate::types::SqlType::new(23)];
    let sql = "select * from x, y where xa = ya and yb = $1";
    let p = Prepared::new(&db, &settings, &PlanSettings::default(), sql, &types, &env).unwrap();
    let learn = p.planned.learn().unwrap();
    for (value, rows) in [(1, 10), (2, 900), (3, 100)] {
        let gave = |p: &crate::feedback::Part| match p.tables.len() {
            1 => scan(rows),
            _ => joined(rows),
        };
        let gave: Vec<_> = learn.parts().iter().map(gave).collect();
        let params: Arc<[Datum]> = [Datum::Int4(value)].into();
        let run = learn.run(&params, Arc::new(|_| Some(1_000.0)));
        run.ended(&gave);
        assert_eq!(db.history.len(), 3);
    }
}
