//! Plans made again by what their runs counted (AC-724, AC-725). The counts are made up here.

use pscale_exec::ops::Gave;

use super::tests::env;
use super::*;
use crate::feedback::shape_tests::Counting;

/// A session of a database whose tables have a thousand rows.
pub(super) struct Session {
    pub db: Counting,
    pub cache: PlanCache,
    pub key: CacheKey,
}

impl Session {
    pub(super) fn new() -> Session {
        let db = Counting::new();
        let key = CacheKey {
            database: 1,
            catalog_version: db.version(),
            search_path: Settings::default().search_path,
            role: 10,
            row_security: true,
            standard_conforming_strings: true,
            plan: PlanSettings::default(),
        };
        let cache = PlanCache::new(1 << 20);
        Session { db, cache, key }
    }

    pub(super) fn plan(&mut self, sql: &str) -> Hit {
        let settings = Settings::default();
        let hit = self.cache.plan(&self.db, &settings, &self.key, sql, &env());
        hit.unwrap_or_else(|e| panic!("{sql}: {e:?}"))
    }

    /// Runs `x` joined with `y` where `xb = b` and `yb = c`, which give so many rows, and the join as
    /// many as the fewer of them.
    pub(super) fn run(&mut self, (b, c): (i32, i32), rows: (u64, u64)) -> Arc<Cached> {
        let sql = format!("select * from x, y where xa = ya and xb = {b} and yb = {c}");
        let hit = self.plan(&sql);
        assert_eq!(hit.params, [Datum::Int4(b), Datum::Int4(c)]);
        tell(&hit, |tables| match tables {
            [0] => scan(rows.0),
            [1] => scan(rows.1),
            _ => joined(rows.0.min(rows.1)),
        });
        hit.plan
    }
}

pub(super) fn scan(rows: u64) -> Option<Gave> {
    Some(Gave {
        rows,
        read: Some(1_000),
        whole: true,
        ..Gave::default()
    })
}

pub(super) fn joined(rows: u64) -> Option<Gave> {
    Some(Gave {
        rows,
        whole: true,
        ..Gave::default()
    })
}

/// Ends a run of `hit` in which the piece over the tables with these places in the catalog gave what
/// `gave` says.
pub(super) fn tell(hit: &Hit, gave: impl Fn(&[u32]) -> Option<Gave>) {
    let Some(learn) = &hit.plan.generic.learn else {
        return;
    };
    let parts = learn.parts().iter();
    let least = parts.clone().flat_map(|p| &p.tables).map(|t| t.0).min();
    let gave: Vec<_> = parts
        .map(|p| {
            let tables = p.tables.iter().map(|t| t.0 - least.unwrap());
            gave(&tables.collect::<Vec<_>>())
        })
        .collect();
    let learner = hit.learner().expect("it learns");
    let run = learner.run(&hit.params.clone().into(), Arc::new(|_| Some(1_000.0)));
    run.ended(&gave);
}

/// What a plan was made for: the rows of `x` and of `y`.
pub(super) fn made_for(plan: &Cached) -> (f64, f64) {
    let parts = plan.generic.learn.as_ref().expect("it learns").parts();
    let mut leaves: Vec<_> = parts.iter().filter(|p| p.piece.leaf).collect();
    leaves.sort_by_key(|p| p.tables[0].0);
    (leaves[0].rows, leaves[1].rows)
}

pub(super) fn same(a: &Arc<Cached>, b: &Arc<Cached>) -> bool {
    Arc::ptr_eq(a, b)
}

#[test]
fn a_plan_whose_guess_was_far_off_is_made_again_once() {
    let mut s = Session::new();
    // 5 of 1,000 are guessed for `=`.
    let first = s.run((1, 1), (900, 7));
    assert_eq!(made_for(&first), (5.0, 5.0));
    let second = s.run((1, 1), (900, 7));
    assert_eq!(made_for(&second), (900.0, 7.0));
    for _ in 0..20 {
        assert!(same(&s.run((1, 1), (900, 7)), &second));
    }
    assert_eq!(s.cache.len(), 1);
}

#[test]
fn a_guess_that_was_about_right_stays() {
    let mut s = Session::new();
    let first = s.run((1, 1), (12, 0));
    for _ in 0..5 {
        assert!(same(&s.run((1, 1), (12, 0)), &first));
    }
}

#[test]
fn constants_that_keep_other_rows_get_a_plan_of_their_own() {
    let mut s = Session::new();
    s.run((1, 1), (900, 7));
    let shared = s.run((1, 1), (900, 7));
    // `xb = 2` keeps one row: the next with it, whatever `yb` is, has its own.
    assert!(same(&s.run((2, 1), (1, 7)), &shared));
    let own = s.run((2, 1), (1, 7));
    assert_eq!(made_for(&own), (1.0, 7.0));
    assert!(same(&s.run((2, 5), (1, 8)), &own));
    assert!(same(&s.run((1, 5), (900, 8)), &shared));
    // Of these, `yb = 9` keeps many: a third, for both constants.
    assert!(same(&s.run((2, 9), (1, 800)), &own));
    let both = s.run((2, 9), (1, 800));
    assert_eq!(made_for(&both), (1.0, 800.0));
    for _ in 0..3 {
        assert!(same(&s.run((2, 9), (1, 800)), &both));
        assert!(same(&s.run((2, 1), (1, 7)), &own));
        assert!(same(&s.run((1, 1), (900, 7)), &shared));
    }
    assert_eq!(s.cache.len(), 3);
}

#[test]
fn four_sets_of_constants_at_most_have_plans_of_their_own() {
    let mut s = Session::new();
    s.run((0, 1), (900, 7));
    s.run((0, 1), (900, 7));
    for _ in 0..4 {
        for b in 1..20 {
            s.run((b, 1), (1, 7));
        }
        // The one that the shared plan is made for keeps it in use.
        s.run((0, 1), (900, 7));
    }
    assert!(s.cache.len() <= 5, "{}", s.cache.len());
}

#[test]
fn a_plan_that_does_more_than_the_one_before_is_taken_back() {
    let mut s = Session::new();
    let run = |s: &mut Session, sql: &str, read: u64| {
        let hit = s.plan(sql);
        tell(&hit, |tables| match tables {
            [0] => Some(Gave {
                rows: 900,
                read: Some(read),
                whole: true,
                ..Gave::default()
            }),
            [1] => scan(7),
            _ => joined(7),
        });
        hit.plan
    };
    let one = "select * from x, y where xa = ya and xb = 1 and yb = 1";
    let first = run(&mut s, one, 1_000);
    let second = run(&mut s, one, 90_000);
    assert!(!same(&first, &second));
    for _ in 1..8 {
        let plan = run(&mut s, one, 90_000);
        assert!(same(&plan, &second) || plan.generic.learn.is_none());
    }
    let back = run(&mut s, one, 1_000);
    assert!(back.generic.learn.is_none(), "it stays");
    assert!(Arc::ptr_eq(&back.generic.query, &first.generic.query));
    // Other constants keep the new one.
    let other = "select * from x, y where xa = ya and xb = 3 and yb = 1";
    assert!(same(&run(&mut s, other, 1_000), &second));
    assert!(same(&run(&mut s, one, 1_000), &back));
}

#[test]
fn a_few_rows_by_key_tell_something_and_change_no_plan() {
    let mut s = Session::new();
    let sql = "select * from x, y where xa = ya and xb = 1 and yb = 1";
    let by_key = |rows, read| {
        Some(Gave {
            rows,
            read: Some(read),
            looks_up: true,
            by_key: true,
            whole: false,
        })
    };
    let run = |s: &mut Session, read: u64| {
        let hit = s.plan(sql);
        tell(&hit, |tables| match tables {
            [0] => scan(5),
            [1] => by_key(read, read),
            _ => joined(read),
        });
        hit.plan
    };
    let first = run(&mut s, 30);
    assert!(same(&run(&mut s, 30), &first));
    // 64 of 64 beside 8 at 1 in 200 are most of a thousand, and enough to say so.
    run(&mut s, 64);
    let (x, y) = made_for(&run(&mut s, 64));
    assert!(x == 5.0 && y > 800.0 && y < 900.0, "{x} {y}");
}

#[test]
fn a_piece_that_was_not_read_to_its_end_tells_nothing() {
    let mut s = Session::new();
    let hit = s.plan("select * from x, y where xa = ya and xb = 1 and yb = 1");
    tell(&hit, |_| {
        Some(Gave {
            rows: 900,
            read: Some(950),
            ..Gave::default()
        })
    });
    assert!(s.db.history.is_empty());
    tell(&hit, |_| None);
    assert!(s.db.history.is_empty());
}

#[test]
fn a_prepared_join_is_planned_again_and_taken_back() {
    let db = Counting::new();
    let (settings, plan) = (Settings::default(), PlanSettings::default());
    let sql = "select * from x, y where xa = ya and xb = 1 and yb = $1";
    let types = [crate::types::SqlType::new(23)];
    let mut p = Prepared::new(&db, &settings, &plan, sql, &types, &env()).unwrap();
    let run = |p: &mut Prepared, read: u64| {
        p.revalidate(&db, &settings, &env()).unwrap();
        let (_, literals) = p.program().unwrap();
        let params: Arc<[Datum]> = [&[Datum::Int4(3)], literals].concat().into();
        let learn = p.planned.learn().cloned();
        if let Some(learn) = &learn {
            let gave = |p: &crate::feedback::Part| match p.tables.len() {
                1 => Some(Gave {
                    rows: 700,
                    read: Some(read),
                    whole: true,
                    ..Gave::default()
                }),
                _ => joined(700),
            };
            let gave: Vec<_> = learn.parts().iter().map(gave).collect();
            let run = learn.run(&params, Arc::new(|_| Some(1_000.0)));
            run.ended(&gave);
        }
        learn
    };
    let first = run(&mut p, 1_000).unwrap();
    let second = run(&mut p, 90_000).unwrap();
    assert!(!Arc::ptr_eq(&first, &second));
    assert!(second.parts().iter().all(|p| p.counted));
    for _ in 0..9 {
        run(&mut p, 90_000);
    }
    assert!(run(&mut p, 1_000).is_none(), "the first one stays");
}

#[test]
fn without_the_setting_nothing_learns() {
    let mut s = Session::new();
    s.key.plan.feedback = false;
    let plan = s.run((1, 1), (900, 7));
    assert!(plan.generic.learn.is_none() && !plan.generic.query.counts());
    let learns = Session::new().plan(JOIN).plan;
    assert!(learns.generic.bytes > plan.generic.bytes);
    assert!(s.db.history.is_empty());
    assert!(same(&s.run((1, 1), (900, 7)), &plan));
}

const JOIN: &str = "select * from x, y where xa = ya and xb = 1 and yb = 2";

#[test]
fn a_plan_of_which_nothing_is_counted_is_not_made_again() {
    let mut s = Session::new();
    // Three relations by guesses alone are worth another plan once there are counts.
    let sql = "select * from x, y, x z where x.xa = ya and z.xa = ya and x.xb = 1 and yb = 2";
    let first = s.plan(sql);
    for _ in 0..3 {
        tell(&first, |_| None);
        assert!(same(&s.plan(sql).plan, &first.plan));
    }
    // Nor again and again if what is counted is not found.
    let part = |p: &[u32]| match p {
        [_] => scan(5),
        _ => joined(1),
    };
    tell(&first, part);
    let second = s.plan(sql);
    assert!(!same(&second.plan, &first.plan));
    s.db.history = Arc::default();
    tell(&second, part);
    for _ in 0..3 {
        let hit = s.plan(sql);
        assert!(same(&hit.plan, &second.plan));
        tell(&hit, part);
    }
}

/// Ends a run of `p` whose scans kept `rows` of a thousand.
pub(super) fn tell_prepared(p: &Prepared, rows: u64) {
    let learn = p.planned.learn().expect("it learns");
    let gave = |p: &crate::feedback::Part| match p.tables.len() {
        1 => scan(rows),
        _ => joined(rows),
    };
    let gave: Vec<_> = learn.parts().iter().map(gave).collect();
    let literals = p.program().unwrap().1.to_vec();
    let run = learn.run(&literals.into(), Arc::new(|_| Some(1_000.0)));
    run.ended(&gave);
}

#[test]
fn who_shares_a_prepared_plan_gets_the_one_made_after_it() {
    let db = Counting::new();
    let (settings, env) = (Settings::default(), env());
    let new = || Prepared::new(&db, &settings, &PlanSettings::default(), JOIN, &[], &env);
    let mut a = new().unwrap();
    let first = Arc::clone(&a.planned);
    let mut b = Prepared::of(Arc::clone(&first), db.version(), &env).unwrap();
    tell_prepared(&a, 700);
    assert!(!a.stands(&db, &settings) && a.is_valid(&db, &settings));
    a.revalidate(&db, &settings, &env).unwrap();
    assert!(!Arc::ptr_eq(&a.planned, &first));
    assert!(!b.stands(&db, &settings));
    b.revalidate(&db, &settings, &env).unwrap();
    assert!(Arc::ptr_eq(&a.planned, &b.planned));
    assert!(b.stands(&db, &settings));
    // It holds the plan before too.
    let one = new().unwrap().bytes();
    assert!(a.bytes() > 3 * one / 2 && a.bytes() < 3 * one);
}

#[test]
fn a_prepared_statement_outlives_settings_that_its_text_fails_under() {
    use pscale_exec::scalar::datetime::{DateOrder, DateStyle};
    let db = Counting::new();
    let settings = Settings::default();
    let of = |order| DateStyle {
        order,
        ..DateStyle::default()
    };
    let (dmy, mdy) = (of(DateOrder::Dmy).into(), of(DateOrder::Mdy).into());
    let (dmy, mdy) = (
        Env {
            style: &dmy,
            ..env()
        },
        Env {
            style: &mdy,
            ..env()
        },
    );
    let sql = format!("{JOIN} and xb < '13/01/2020'::date - '01/01/2020'::date");
    let mut p = Prepared::new(&db, &settings, &PlanSettings::default(), &sql, &[], &dmy).unwrap();
    let first = Arc::clone(&p.planned);
    let values = p.program().unwrap().1.to_vec();
    for n in 0..3 {
        tell_prepared(&p, 900);
        assert_eq!(p.stands(&db, &settings), n > 0, "it is not tried again");
        p.revalidate(&db, &settings, &mdy).unwrap();
        assert!(Arc::ptr_eq(&p.planned, &first), "it stands");
        assert_eq!(p.program().unwrap().1, values);
    }
}

#[test]
fn a_text_that_reads_as_other_constants_makes_no_plan_in_place_of_a_prepared_one() {
    let db = Counting::new();
    let (settings, env) = (Settings::default(), env());
    let sql = format!(r"{JOIN} and xb < length('\\')");
    let mut p = Prepared::new(&db, &settings, &PlanSettings::default(), &sql, &[], &env).unwrap();
    let first = Arc::clone(&p.planned);
    tell_prepared(&p, 900);
    let escapes = Settings {
        standard_conforming_strings: false,
        ..settings
    };
    p.revalidate(&db, &escapes, &env).unwrap();
    assert!(Arc::ptr_eq(&p.planned, &first));
}
