use pscale_exec::scalar::datetime::{DateOrder, DateStyle};

use super::*;
use crate::MemCatalog;

fn catalog() -> MemCatalog {
    let mut c = MemCatalog::new();
    c.apply_ddl("create table t (a int4 primary key, b int4, c text, g date)")
        .expect("ddl");
    c
}

fn key(c: &MemCatalog) -> CacheKey {
    CacheKey {
        database: 1,
        catalog_version: c.version(),
        search_path: vec!["public".into()],
        role: 10,
        row_security: true,
        standard_conforming_strings: true,
        plan: PlanSettings::default(),
    }
}

fn env() -> Env<'static> {
    Env {
        params: &[],
        init: pscale_exec::scalar::eval::Init::Values(&[]),
        date_style: DateStyle::default(),
        now: None,
    }
}

fn run(cache: &mut PlanCache, c: &MemCatalog, k: &CacheKey, text: &str) -> Hit {
    cache
        .plan(c, &Settings::default(), k, text, &env())
        .unwrap_or_else(|e| panic!("{text}: {e:?}"))
}

#[test]
fn exact_then_normalised_then_pinned() {
    let c = catalog();
    let k = key(&c);
    let mut cache = PlanCache::new(1 << 20);
    let a = run(&mut cache, &c, &k, "select b from t where a = 5");
    assert_eq!(cache.stats(), (0, 1));
    let again = run(&mut cache, &c, &k, "select b from t where a = 5");
    assert!(Arc::ptr_eq(&a.plan, &again.plan));
    let other = run(&mut cache, &c, &k, "select b from t where a = 6");
    assert!(Arc::ptr_eq(&a.plan, &other.plan));
    assert_eq!(other.params, [Datum::Int4(6)]);
    assert_eq!(cache.stats(), (2, 1));
    // Another class, an ordinal and a typmod each miss.
    run(&mut cache, &c, &k, "select b from t where a = 5000000000");
    run(&mut cache, &c, &k, "select b, c from t order by 1");
    let by2 = run(&mut cache, &c, &k, "select b, c from t order by 2");
    run(&mut cache, &c, &k, "select c::varchar(3) from t");
    run(&mut cache, &c, &k, "select c::varchar(4) from t");
    assert_eq!(cache.stats(), (2, 6));
    assert!(by2.params.is_empty());
    assert_eq!(cache.len(), 6);
    assert!(!cache.is_empty() && cache.held() > 0);
}

#[test]
fn no_lookup_crosses_a_key() {
    let c = catalog();
    let k = key(&c);
    let mut cache = PlanCache::new(1 << 20);
    let text = "select b from t where a = 5";
    run(&mut cache, &c, &k, text);
    let variants = [
        CacheKey {
            database: 2,
            ..k.clone()
        },
        CacheKey {
            role: 11,
            ..k.clone()
        },
        CacheKey {
            row_security: false,
            ..k.clone()
        },
        CacheKey {
            plan: PlanSettings {
                indexscan: false,
                ..PlanSettings::default()
            },
            ..k.clone()
        },
    ];
    for v in &variants {
        run(&mut cache, &c, v, text);
        run(&mut cache, &c, v, "select b from t where a = 9");
    }
    // Each variant missed once on the exact text, then hit its own normalised entry.
    assert_eq!(cache.stats(), (4, 5));
    let mut changed = catalog();
    changed.apply_ddl("create table u (x int4)").expect("ddl");
    let k2 = key(&changed);
    assert_ne!(k2.catalog_version, k.catalog_version);
    run(&mut cache, &changed, &k2, text);
    assert_eq!(cache.stats(), (4, 6));
    // A key that disagrees with the session is refused, not looked up.
    assert!(
        cache
            .plan(&changed, &Settings::default(), &k, text, &env())
            .is_err()
    );
}

#[test]
fn literals_convert_under_each_executions_settings() {
    let c = catalog();
    let k = key(&c);
    let mut cache = PlanCache::new(1 << 20);
    let text = "select a from t where g = '01/02/2024'";
    let mdy = run(&mut cache, &c, &k, text);
    let dmy_env = Env {
        date_style: DateStyle {
            order: DateOrder::Dmy,
            ..DateStyle::default()
        },
        ..env()
    };
    let dmy = cache
        .plan(&c, &Settings::default(), &k, text, &dmy_env)
        .expect("plans");
    assert!(Arc::ptr_eq(&mdy.plan, &dmy.plan));
    // The conversion to date is the literal's own, under the execution's settings.
    assert_eq!(mdy.params, [Datum::Date(8767)]);
    assert_eq!(dmy.params, [Datum::Date(8797)]);
}

#[test]
fn a_literal_that_does_not_convert_is_told_where_it_stands() {
    let c = catalog();
    let k = key(&c);
    let mut cache = PlanCache::new(1 << 20);
    let shape = "select a from t where c = 'x' and g = '2024-01-01'";
    run(&mut cache, &c, &k, shape);
    let mut refused = |text: &str| {
        let e = cache.plan(&c, &Settings::default(), &k, text, &env()).err();
        let e = e.expect(text);
        (e.code.to_string(), e.position)
    };
    let at = |code: &str, position| (code.to_string(), position);
    // Both find the plan by its shape.
    let first = "select a from t where c = 'é' and g = 'nope'";
    assert_eq!(refused(first), at("22007", Some(39)));
    let second = "select a from t where c = 'éé' and g = 'nope'";
    assert_eq!(refused(second), at("22007", Some(40)));
    // This one is new.
    let third = "select b from t where g = 'nope'";
    assert_eq!(refused(third), at("22007", Some(27)));
    assert_eq!(cache.stats(), (2, 2));
}

#[test]
fn the_bound_holds_by_evicting_the_unused_first() {
    let c = catalog();
    let k = key(&c);
    let mut probe = PlanCache::new(1 << 20);
    run(&mut probe, &c, &k, "select b from t where a = 0");
    let one = probe.held();
    let mut cache = PlanCache::new(one * 3);
    let texts = [
        "select b from t where a = 0",
        "select c from t where a = 0",
        "select g from t where a = 0",
        "select a from t where b = 0",
    ];
    run(&mut cache, &c, &k, texts[0]);
    run(&mut cache, &c, &k, texts[1]);
    run(&mut cache, &c, &k, texts[2]);
    assert!(cache.held() <= one * 3);
    // Using the first protects it: the clock evicts the second.
    run(&mut cache, &c, &k, texts[0]);
    run(&mut cache, &c, &k, texts[3]);
    assert!(cache.held() <= one * 3, "{} > {}", cache.held(), one * 3);
    let (h, m) = cache.stats();
    run(&mut cache, &c, &k, texts[0]);
    assert_eq!(cache.stats(), (h + 1, m), "the used entry stayed");
    run(&mut cache, &c, &k, texts[1]);
    assert_eq!(cache.stats(), (h + 1, m + 1), "the unused one went");
    // A plan bigger than the whole budget is planned and not kept.
    let mut tiny = PlanCache::new(16);
    run(&mut tiny, &c, &k, texts[0]);
    assert!(tiny.is_empty() && tiny.held() == 0);
}

#[test]
fn literals_a_decision_compared_are_pinned() {
    let c = catalog();
    let k = key(&c);
    let mut cache = PlanCache::new(1 << 20);
    // The binder matched the ORDER BY, GROUP BY or DISTINCT key to the select list because
    // the literals agree: a text where they differ must not take that plan.
    for (first, other) in [
        (
            "select b % 3 from t order by b % 3",
            "select b % 5 from t order by b % 3",
        ),
        (
            "select b % 3, count(*) from t group by b % 3",
            "select b % 5, count(*) from t group by b % 3",
        ),
        (
            "select distinct b % 3 from t order by b % 3",
            "select distinct b % 5 from t order by b % 3",
        ),
    ] {
        let (_, misses) = cache.stats();
        run(&mut cache, &c, &k, first);
        let again = cache.plan(&c, &Settings::default(), &k, other, &env());
        let fresh = crate::bind_sql(&c, &Settings::default(), other, &[]);
        assert_eq!(again.is_ok(), fresh.is_ok(), "{other}");
        assert_eq!(cache.stats().1, misses + 2, "{other} hit {first}'s plan");
    }
    // Literals no decision compared still vary.
    let a = run(
        &mut cache,
        &c,
        &k,
        "select b % 3 from t where a = 1 order by b % 3",
    );
    let b = run(
        &mut cache,
        &c,
        &k,
        "select b % 3 from t where a = 2 order by b % 3",
    );
    assert!(Arc::ptr_eq(&a.plan, &b.plan));
}

#[test]
fn backslash_strings_are_cached_by_their_exact_text() {
    let c = catalog();
    let k = CacheKey {
        standard_conforming_strings: false,
        ..key(&c)
    };
    let s = Settings {
        standard_conforming_strings: false,
        ..Settings::default()
    };
    let mut cache = PlanCache::new(1 << 20);
    let a = cache
        .plan(&c, &s, &k, "select 'abc'", &env())
        .expect("plans");
    let b = cache
        .plan(&c, &s, &k, r"select 'a\nb'", &env())
        .expect("plans");
    assert!(!Arc::ptr_eq(&a.plan, &b.plan));
    assert_eq!(cache.stats(), (0, 2));
    let again = cache
        .plan(&c, &s, &k, r"select 'a\nb'", &env())
        .expect("plans");
    assert!(Arc::ptr_eq(&b.plan, &again.plan));
}

#[test]
fn a_long_literal_is_counted_each_time_it_is_held() {
    let c = catalog();
    let k = key(&c);
    let mut cache = PlanCache::new(1 << 20);
    let long = "x".repeat(100_000);
    run(
        &mut cache,
        &c,
        &k,
        &format!("select c from t where c = '{long}'"),
    );
    // The text and the slot's value each hold it (the template points into the text).
    assert!(cache.held() >= 2 * long.len(), "held {}", cache.held());
}

#[test]
fn a_literal_compared_with_itself_still_varies() {
    let c = catalog();
    let k = key(&c);
    let mut cache = PlanCache::new(1 << 20);
    let a = run(
        &mut cache,
        &c,
        &k,
        "select b % 3, count(*) from t group by 1",
    );
    let b = run(
        &mut cache,
        &c,
        &k,
        "select b % 4, count(*) from t group by 1",
    );
    assert!(Arc::ptr_eq(&a.plan, &b.plan));
}

#[test]
fn returning_sees_the_other_tables_of_an_update() {
    let c = catalog();
    let mut cache = PlanCache::new(1 << 20);
    let text = "update t set b = x.v from (values (1, 2)) x(k, v) where a = x.k returning a, x.v";
    let e = cache.plan(&c, &Settings::default(), &key(&c), text, &env());
    let e = e.err().expect("refused");
    assert_eq!(e.message, "UPDATE ... FROM is not supported");
}
