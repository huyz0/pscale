//! Plan shapes: the access path, join method and folding each rule promises (AC-40, AC-43).

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{JoinKind, KeyBound, PhysicalPlan as P};
use pscale_exec::types::Datum;

use super::{PlanSettings, plan_with};
use crate::{MemCatalog, Settings, bind_sql};

pub(super) const DDL: &str = "create table t (a int4 primary key, b int4, c text);
    create index t_b on t (b);
    create table u (x int4, y text);
    create table k (p int4, q int4, r int4, primary key (p, q));
    create index k_rq on k (r, q);
    create table s (v varchar(3));
    create table n (c cidr, v varchar(9), m macaddr, primary key (c, v));";

pub(super) fn root(sql: &str, settings: PlanSettings) -> Result<P, crate::SqlError> {
    let mut c = MemCatalog::new();
    c.apply_ddl(DDL).expect("ddl");
    let b = bind_sql(&c, &Settings::default(), sql, &[]).expect("binds");
    Ok(plan_with(&b, &settings)?.root)
}

/// The node under the output projection.
pub(super) fn body(sql: &str, settings: PlanSettings) -> P {
    match root(sql, settings).expect("plans") {
        P::Project { input, .. } => *input,
        other => panic!("no output projection: {other:?}"),
    }
}

fn int(v: i32) -> X {
    X::lit(Datum::Int4(v))
}

fn off(indexscan: bool, hashjoin: bool) -> PlanSettings {
    PlanSettings {
        indexscan,
        hashjoin,
        ..PlanSettings::default()
    }
}

#[test]
fn whole_primary_key_by_equality_is_a_point_get() {
    let p = body("select * from t where a = 3", PlanSettings::default());
    assert!(
        matches!(&p, P::PkGet { key, filter: None, .. } if key == &[int(3)]),
        "{p:?}"
    );
    // Reversed operands, a residual conjunct, and a composite key in any conjunct order.
    let p = body(
        "select * from t where 3 = a and c = 'x'",
        PlanSettings::default(),
    );
    assert!(
        matches!(&p, P::PkGet { key, filter: Some(_), .. } if key == &[int(3)]),
        "{p:?}"
    );
    let p = body(
        "select * from k where q = 2 and p = 1",
        PlanSettings::default(),
    );
    assert!(
        matches!(&p, P::PkGet { key, .. } if key == &[int(1), int(2)]),
        "{p:?}"
    );
}

#[test]
fn index_prefix_equality_and_range_give_exact_bounds() {
    let b = |v: Vec<X>, inclusive| {
        Some(KeyBound {
            values: v,
            inclusive,
        })
    };
    let p = body("select a from t where b = 5", PlanSettings::default());
    assert!(
        matches!(&p, P::IndexScan { lo, hi, filter: None, .. } if *lo == b(vec![int(5)], true) && *hi == b(vec![int(5)], true)),
        "{p:?}"
    );
    let p = body(
        "select a from t where b > 5 and b <= 9",
        PlanSettings::default(),
    );
    assert!(
        matches!(&p, P::IndexScan { lo, hi, filter: None, .. } if *lo == b(vec![int(5)], false) && *hi == b(vec![int(9)], true)),
        "{p:?}"
    );
    let p = body("select a from t where 5 < b", PlanSettings::default());
    assert!(
        matches!(&p, P::IndexScan { lo, hi: None, .. } if *lo == b(vec![int(5)], false)),
        "{p:?}"
    );
    // Equality on the leading column, then a range on the next.
    let p = body(
        "select p from k where r = 1 and q < 4",
        PlanSettings::default(),
    );
    assert!(
        matches!(&p, P::IndexScan { lo, hi, .. } if *lo == b(vec![int(1)], true) && *hi == b(vec![int(1), int(4)], false)),
        "{p:?}"
    );
}

#[test]
fn otherwise_a_scan_with_the_filter_pushed_in() {
    for sql in [
        "select a from t where c = 'x'",
        "select a from t where b = a",
        "select a from t where b + 1 = 5",
        "select p from k where q = 1",
    ] {
        let p = body(sql, PlanSettings::default());
        assert!(
            matches!(
                &p,
                P::SeqScan {
                    filter: Some(_),
                    ..
                }
            ),
            "{sql}: {p:?}"
        );
    }
    let p = body("select a from t where a = 3", off(false, true));
    assert!(
        matches!(
            &p,
            P::SeqScan {
                filter: Some(_),
                ..
            }
        ),
        "{p:?}"
    );
    // Both scans off: the index path is still the cheaper last resort.
    let both = PlanSettings {
        indexscan: false,
        seqscan: false,
        ..PlanSettings::default()
    };
    let p = body("select a from t where a = 3", both);
    assert!(matches!(&p, P::PkGet { .. }), "{p:?}");
}

#[test]
fn equi_joins_hash_unless_turned_off() {
    let sql = "select a, y from t join u on a = x and y <> c";
    let p = body(sql, PlanSettings::default());
    assert!(
        matches!(&p, P::HashJoin { keys, residual: Some(_), .. } if keys == &[(X::col(0), X::col(0))]),
        "{p:?}"
    );
    let p = body(sql, off(true, false));
    assert!(matches!(&p, P::NestedLoopJoin { .. }), "{p:?}");
    let p = body("select a from t join u on a < x", PlanSettings::default());
    assert!(matches!(&p, P::NestedLoopJoin { .. }), "{p:?}");
}

#[test]
fn constants_fold_at_plan_time() {
    let e = root("select 1 / 0", PlanSettings::default()).expect_err("22012");
    assert_eq!(e.code.as_str(), "22012");
    let e = root("select a from t where b = 1 / 0", PlanSettings::default()).expect_err("22012");
    assert_eq!(e.code.as_str(), "22012");
    for sql in [
        "select a from t where false",
        "select a from t where 1 = 2",
        "select a from t where null",
    ] {
        let p = body(sql, PlanSettings::default());
        assert!(
            matches!(&p, P::Values { rows, .. } if rows.is_empty()),
            "{sql}: {p:?}"
        );
    }
    let p = root("select a + (2 * 3) from t", PlanSettings::default()).expect("plans");
    let P::Project { exprs, .. } = &p else {
        panic!("{p:?}")
    };
    assert_eq!(
        exprs[0].0,
        X::col(0).binary(pscale_exec::expr::BinaryOp::Add, int(6))
    );
}

/// The join under the output projection and any filter left above it.
pub(super) fn join_of(p: &P) -> (&P, bool) {
    match p {
        P::Filter { input, .. } => (join_of(input).0, true),
        p => (p, false),
    }
}

#[test]
fn filters_move_below_joins_to_the_side_they_read() {
    let p = body(
        "select a from t, u where a = x and b > 3 and y = 'q'",
        PlanSettings::default(),
    );
    let (j, above) = join_of(&p);
    assert!(!above, "{p:?}");
    let P::HashJoin {
        left,
        right,
        kind: JoinKind::Inner,
        residual: None,
        ..
    } = j
    else {
        panic!("{p:?}")
    };
    assert!(matches!(**left, P::IndexScan { .. }), "{left:?}");
    assert!(
        matches!(
            **right,
            P::SeqScan {
                filter: Some(_),
                ..
            }
        ),
        "{right:?}"
    );
}

#[test]
fn scans_read_only_the_columns_used() {
    let proj = |sql: &str| {
        let mut found = None;
        fn walk<'p>(p: &'p P, found: &mut Option<&'p [usize]>) {
            match p {
                P::SeqScan {
                    projection, table, ..
                }
                | P::IndexScan {
                    projection, table, ..
                }
                | P::PkGet {
                    projection, table, ..
                } if table.name == "t" => {
                    found.get_or_insert(projection);
                }
                p => p.children().into_iter().for_each(|c| walk(c, found)),
            }
        }
        let p = root(sql, PlanSettings::default()).expect("plans");
        walk(&p, &mut found);
        found.map(<[usize]>::to_vec).expect("a scan")
    };
    assert_eq!(proj("select c from t where b = 1 and a > 0"), [2]);
    assert_eq!(proj("select y from t join u on a = x where c = 'q'"), [0]);
    assert_eq!(proj("select c from t where b = 1"), [2]);
    assert_eq!(proj("select count(*) from t"), [0]);
    assert_eq!(proj("select a from t order by c"), [0, 2]);
}

#[test]
fn assignment_to_a_length_limited_string_raises_or_drops_spaces() {
    let e = root("insert into s values ('abcd')", PlanSettings::default()).expect_err("22001");
    assert_eq!(
        (e.code.as_str(), e.message.as_str()),
        ("22001", "value too long for type character varying(3)")
    );
    root("insert into s values ('abc   ')", PlanSettings::default()).expect("excess spaces drop");
    root(
        "insert into s values ('ab'), (null)",
        PlanSettings::default(),
    )
    .expect("fits");
    root("insert into s select v from s", PlanSettings::default()).expect("same type");
    root("update s set v = v || 'x'", PlanSettings::default())
        .expect("a computed value is checked when it is assigned");
}

/// A small deterministic generator for the join-order checks.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

#[test]
fn dynamic_programming_finds_the_brute_force_optimum() {
    let mut rng = Lcg(7);
    for n in 2..=6 {
        for _ in 0..40 {
            let rows: Vec<f64> = (0..n).map(|_| (1 + rng.next() % 100_000) as f64).collect();
            let mut edges = Vec::new();
            for i in 1..n {
                // A connected graph plus some extra edges.
                let j = (rng.next() as usize) % i;
                edges.push((j, i, 1.0 / (1 + rng.next() % 1000) as f64));
            }
            for _ in 0..rng.next() % 3 {
                let (a, b) = ((rng.next() as usize) % n, (rng.next() as usize) % n);
                if a != b {
                    edges.push((a.min(b), a.max(b), 1.0 / (1 + rng.next() % 50) as f64));
                }
            }
            let (dp, greedy, brute) = super::joinorder::tests::test_group(&rows, &edges);
            assert!(
                (dp.cost - brute).abs() <= brute * 1e-9,
                "{rows:?} {edges:?}: {} vs {brute}",
                dp.cost
            );
            assert!(greedy.cost >= dp.cost * (1.0 - 1e-9));
        }
    }
}

#[test]
fn joins_follow_conditions_not_cross_products() {
    // t joins k only through u: the plan never joins t with k directly.
    let p = body(
        "select a from t, k, u where a = x and x = p",
        PlanSettings::default(),
    );
    fn cross(p: &P) -> bool {
        match p {
            P::NestedLoopJoin {
                predicate: None, ..
            } => true,
            p => p.children().into_iter().any(cross),
        }
    }
    assert!(!cross(&p), "{p:?}");
    // With no condition at all a cross product is the only way.
    let p = body("select a from t, u", PlanSettings::default());
    assert!(cross(&p), "{p:?}");
}

#[test]
fn twelve_relation_join_plans_every_join() {
    // Its time (AC-42, at most 5 ms) is the `plan/join12` benchmark.
    let mut sql = String::from("select t0.a from t t0");
    for i in 1..12 {
        sql.push_str(&format!(" join t t{i} on t{i}.a = t{}.b", i - 1));
    }
    let p = body(&sql, PlanSettings::default());
    fn joins(p: &P) -> usize {
        usize::from(matches!(p, P::HashJoin { .. } | P::NestedLoopJoin { .. }))
            + p.children().into_iter().map(joins).sum::<usize>()
    }
    assert_eq!(joins(&p), 11, "{p:?}");
}

#[test]
fn not_in_is_a_plain_anti_join_only_when_both_sides_are_never_null() {
    let p = body(
        "select a from t where a not in (select p from k)",
        PlanSettings::default(),
    );
    assert!(
        matches!(
            &p,
            P::HashJoin {
                kind: JoinKind::Anti,
                ..
            }
        ),
        "{p:?}"
    );
    for sql in [
        "select a from t where b not in (select p from k)",
        "select a from t where a not in (select x from u)",
        "select a from t where a not in (select y.p from t left join k y on a = y.p)",
    ] {
        let p = body(sql, PlanSettings::default());
        assert!(
            matches!(
                &p,
                P::HashJoin {
                    kind: JoinKind::NotIn,
                    ..
                }
            ),
            "{sql}: {p:?}"
        );
    }
    let p = body(
        "select a from t where a not in (select x from u where x is not null)",
        PlanSettings::default(),
    );
    assert!(
        matches!(
            &p,
            P::HashJoin {
                kind: JoinKind::Anti,
                ..
            }
        ),
        "{p:?}"
    );
}

#[test]
fn joins_past_the_mask_width_keep_their_written_shape() {
    // Debug frames of a 70-deep join tree outgrow the default test thread's stack.
    on_a_deep_stack(wide_joins);
}

pub(super) fn on_a_deep_stack(f: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new().stack_size(256 << 20);
    thread.spawn(f).expect("thread").join().expect("plans");
}

fn wide_joins() {
    for n in [64, 65, 70] {
        let from: Vec<String> = (0..n).map(|i| format!("t t{i}")).collect();
        let on: Vec<String> = (1..n).map(|i| format!("t{}.a = t{i}.b", i - 1)).collect();
        let sql = format!(
            "select t0.a from {} where {}",
            from.join(", "),
            on.join(" and ")
        );
        let q = root(&sql, PlanSettings::default()).expect("plans");
        q.schema()
            .unwrap_or_else(|e| panic!("{n} relations: {e:?}"));
        // Every relation joined, every condition kept, none a cross product.
        fn count(p: &P, joins: &mut usize, conds: &mut usize, cross: &mut bool) {
            let n = |e: &Option<X>| match e {
                Some(X::And(v)) => v.len(),
                Some(_) => 1,
                None => 0,
            };
            match p {
                P::HashJoin { keys, residual, .. } => {
                    *joins += 1;
                    *conds += keys.len() + n(residual);
                }
                P::NestedLoopJoin { predicate, .. } => {
                    *joins += 1;
                    *conds += n(predicate);
                    *cross |= predicate.is_none();
                }
                _ => {}
            }
            for c in p.children() {
                count(c, joins, conds, cross);
            }
        }
        let (mut joins, mut conds, mut cross) = (0, 0, false);
        count(&q, &mut joins, &mut conds, &mut cross);
        assert_eq!(
            (joins, conds, cross),
            (n - 1, n - 1, false),
            "{n} relations"
        );
    }
}

#[test]
fn the_binder_refuses_one_level_past_its_depth() {
    // Debug frames of a binder 8,200 levels deep outgrow the default test thread's stack.
    std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(|| {
            let c = crate::MemCatalog::new();
            let s = crate::Settings::default();
            let bind = |plus: u32| {
                let sql = format!("select 1{}", " + 1".repeat(plus as usize));
                crate::bind_sql(&c, &s, &sql, &[]).map(|_| ())
            };
            // `n` additions, left-deep, bind `n + 1` levels deep: each sum and the first `1`.
            let deepest = crate::bind::MAX_DEPTH - 1;
            assert!(bind(deepest).is_ok());
            let e = bind(deepest + 1).expect_err("one level too deep");
            assert_eq!(e.code.as_str(), "54001");
        })
        .expect("thread")
        .join()
        .expect("binds");
}

/// A nested `NULLIF` is planned once a level, whichever types it compares.
#[test]
fn nested_nullifs_plan_in_a_node_each() {
    // Debug frames outgrow the default test thread's stack.
    on_a_deep_stack(nested_nullifs);
}

fn nested_nullifs() {
    for (first, other) in [("a", "5::int8"), ("c::date", "'2020-01-01'::timestamptz")] {
        let nested = (0..60).fold(first.to_string(), |e, _| format!("nullif({e}, {other})"));
        let p = root(&format!("select {nested} from t"), PlanSettings::default());
        let nodes = format!("{p:?}").matches("NullIf").count();
        assert_eq!(nodes, 60, "{first}");
    }
}
