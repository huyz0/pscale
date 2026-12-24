//! Access-path choice among indexes, operators flipped to the column's side, and literals as
//! the executor receives them.

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{KeyBound, PhysicalPlan as P};
use pscale_exec::types::Datum;

use super::PlanSettings;
use super::lower::literal;
use super::tests::body;
use crate::ir::Value;
use crate::types::SqlType;

fn bound(v: i32, inclusive: bool) -> Option<KeyBound> {
    Some(KeyBound {
        values: vec![X::lit(Datum::Int4(v))],
        inclusive,
    })
}

#[test]
fn a_constant_on_the_left_bounds_the_index_from_the_column_side() {
    for (sql, lo, hi) in [
        ("select a from t where 9 >= b", None, bound(9, true)),
        ("select a from t where 9 > b", None, bound(9, false)),
        ("select a from t where 5 <= b", bound(5, true), None),
        (
            "select a from t where 5 = b",
            bound(5, true),
            bound(5, true),
        ),
    ] {
        let p = body(sql, PlanSettings::default());
        assert!(
            matches!(&p, P::IndexScan { lo: l, hi: h, .. } if *l == lo && *h == hi),
            "{sql}: {p:?}"
        );
    }
}

/// Each row has another value to compare with, so no index finds it and nothing is computed once.
#[test]
fn a_volatile_value_is_no_index_key() {
    for sql in [
        "select a from t where b = random(1, 9)",
        "select a from t where random(1, 9) > b",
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
}

/// The index that `sql` reads.
fn index_of(c: &crate::MemCatalog, sql: &str) -> String {
    let b = crate::bind_sql(c, &crate::Settings::default(), sql, &[]).expect("binds");
    let plan = super::plan_with(&b, &PlanSettings::default()).expect("plans");
    match plan.root {
        P::Project { input, .. } => match *input {
            P::IndexScan { index, .. } => index.name,
            p => panic!("{sql}: {p:?}"),
        },
        p => panic!("{sql}: {p:?}"),
    }
}

#[test]
fn the_index_binding_most_columns_wins_and_ties_keep_the_first() {
    let mut c = crate::MemCatalog::new();
    c.apply_ddl(
        "create table m (a int4, b int4, c int4); create index m_a on m (a);
         create index m_b on m (b)",
    )
    .expect("ddl");
    assert_eq!(index_of(&c, "select c from m where a = 1 and b = 2"), "m_a");
    assert_eq!(index_of(&c, "select c from m where b = 1 and a > 0"), "m_b");
    assert_eq!(index_of(&c, "select c from m where a = 1 and b > 0"), "m_a");
    c.apply_ddl(
        "create table k (a int4, b int4, c int4, primary key (a, b)); create index k_b on k (b)",
    )
    .expect("ddl");
    // The rows themselves are an index by the primary key.
    assert_eq!(
        index_of(&c, "select c from k where a > 1 and a < 9"),
        "k_pkey"
    );
    assert_eq!(index_of(&c, "select c from k where a = 1"), "k_pkey");
    assert_eq!(index_of(&c, "select c from k where b = 1"), "k_b");
    assert_eq!(
        index_of(&c, "select c from k where b > 1 and a > 0"),
        "k_pkey"
    );
    // The index that gives one row, and an equality before any range.
    c.apply_ddl(
        "create table w (t int4, id int4, mail int4, tag int4, made int4, primary key (t, id)); \
         create unique index w_mail on w (mail); create index w_tag on w (tag); \
         create index w_made on w (t, made)",
    )
    .expect("ddl");
    for (filter, want) in [
        ("t = 1 and mail = 7", "w_mail"),
        ("t = 1 and id > 0 and id < 9 and mail = 7", "w_mail"),
        ("t > 0 and t < 9 and tag = 7", "w_tag"),
        ("t = 1 and tag = 7", "w_tag"),
        ("t = 1 and id > 0 and tag = 7", "w_tag"),
        ("t = 1 and id > 0 and made > 0", "w_pkey"),
        ("t = 1 and made > 0 and made < 9", "w_made"),
        ("t = 1", "w_pkey"),
        ("t > 0 and mail > 0 and mail < 9", "w_mail"),
    ] {
        let sql = format!("select 1 from w where {filter}");
        assert_eq!(index_of(&c, &sql), want, "{filter}");
    }
    // One conjunct left over is the filter itself, not a conjunction of one.
    let p = body(
        "select a from t where b = 5 and c = 'x'",
        PlanSettings::default(),
    );
    assert!(
        matches!(&p, P::IndexScan { filter: Some(f), .. } if !matches!(f, X::And(_))),
        "{p:?}"
    );
}

#[test]
fn integer_literals_are_values_and_others_cast_from_text() {
    for (oid, want) in [
        (21, Datum::Int2(7)),
        (23, Datum::Int4(7)),
        (20, Datum::Int8(7)),
    ] {
        let x = literal(&Value::Int(7), SqlType::new(oid)).expect("lowers");
        assert!(
            matches!(&x, X::Literal { value, .. } if *value == want),
            "{x:?}"
        );
    }
    // Out of range for the type: cast from text, so the overflow is Postgres's error.
    let x = literal(&Value::Int(70_000), SqlType::new(21)).expect("lowers");
    assert!(matches!(x, X::Cast { .. }), "{x:?}");
    // Unlimited text is the literal itself; a length-limited string is cast to its limit.
    let x = literal(&Value::Str("ab".into()), SqlType::new(25)).expect("lowers");
    assert!(
        matches!(&x, X::Literal { value: Datum::Text(s), .. } if &**s == "ab"),
        "{x:?}"
    );
    let x = literal(&Value::Str("ab".into()), SqlType::with_typmod(1043, 7)).expect("lowers");
    assert!(matches!(x, X::Cast { .. }), "{x:?}");
}

#[test]
fn an_equality_hashes_whichever_side_each_column_is_written() {
    for sql in [
        "select a, y from t join u on a = x",
        "select a, y from t join u on x = a",
    ] {
        for order in [vec![0, 1], vec![1, 0]] {
            let settings = PlanSettings {
                join_order: Some(order.clone()),
                ..PlanSettings::default()
            };
            let p = body(sql, settings);
            assert!(
                matches!(&p, P::HashJoin { keys, residual: None, .. } if keys.len() == 1),
                "{sql} {order:?}: {p:?}"
            );
        }
    }
}

#[test]
fn not_in_is_an_anti_join_exactly_when_both_sides_are_provably_never_null() {
    let plain = |sql: &str| match body(sql, PlanSettings::default()) {
        P::HashJoin {
            kind: pscale_exec::plan::JoinKind::Anti,
            ..
        } => true,
        P::HashJoin {
            kind: pscale_exec::plan::JoinKind::NotIn,
            ..
        } => false,
        p => panic!("{sql}: {p:?}"),
    };
    for (sub, want) in [
        ("select p from k order by p", true),
        ("select p from k limit 3", true),
        ("select 1 from k", true),
        ("select null::int4 from k", false),
        ("select p + 0 from k", false),
        ("select max(p) from k", false),
        ("select p from k group by p", true),
        ("select r from k group by r", false),
        ("select k.p from k join u on k.p = u.x", true),
        ("select k.p from u join k on k.p = u.x", true),
        ("select k.p from k left join u on k.p = u.x", true),
        ("select k.p from u left join k on k.p = u.x", false),
        ("select k.p from k right join u on k.p = u.x", false),
        (
            "select p from k where exists (select 1 from u where x = p)",
            true,
        ),
        ("select x from u where y is not null", false),
        ("select x from u where x is not null and y = 'a'", true),
    ] {
        let sql = format!("select a from t where a not in ({sub})");
        assert_eq!(plain(&sql), want, "{sql}");
    }
    // A cast keeps a never-null operand never null, and `count` is never null.
    for (sql, plain) in [
        (
            "select a from t where a::int8 not in (select p::int8 from k)",
            true,
        ),
        (
            "select a from t where a::int8 not in (select count(*) from k)",
            true,
        ),
        (
            "select a from t where b::int8 not in (select p::int8 from k)",
            false,
        ),
    ] {
        let p = format!("{:?}", body(sql, PlanSettings::default()));
        assert_eq!(!p.contains("NotIn"), plain, "{sql}: {p}");
    }
    // Correlated, it hashes on what correlates it; without an equality there it does not.
    for (sql, hash) in [
        (
            "select a from t where b not in (select r from k where k.q = t.a)",
            true,
        ),
        (
            "select a from t where b not in (select r from k where k.q < t.a)",
            false,
        ),
    ] {
        let p = body(sql, PlanSettings::default());
        assert_eq!(matches!(p, P::HashJoin { .. }), hash, "{sql}: {p:?}");
    }
}

/// The tables a plan reads, left to right.
fn leaves(p: &P, out: &mut Vec<String>) {
    match p {
        P::SeqScan { table, .. } | P::IndexScan { table, .. } | P::PkGet { table, .. } => {
            out.push(table.name.clone());
        }
        other => other.children().into_iter().for_each(|c| leaves(c, out)),
    }
}

#[test]
fn a_forced_join_order_reads_the_tables_in_that_order() {
    let sql = "select a from t, u, s where a = x and y = v";
    for (order, want) in [
        (vec![0, 1, 2], ["t", "u", "s"]),
        (vec![2, 1, 0], ["s", "u", "t"]),
        (vec![1, 0, 2], ["u", "t", "s"]),
    ] {
        let settings = PlanSettings {
            join_order: Some(order.clone()),
            hashjoin: false,
            ..PlanSettings::default()
        };
        let mut got = Vec::new();
        leaves(&body(sql, settings), &mut got);
        assert_eq!(got, want, "{order:?}");
    }
}

/// `cidr` has the operators of `inet` and `varchar` those of `text`: the plan casts the column,
/// which must not hide it from its index or from a hash join.
#[test]
fn a_column_read_as_the_type_of_its_operators_is_still_a_key() {
    let get = "select m from n where c = '10/8' and v = 'a'";
    let p = body(get, PlanSettings::default());
    assert!(
        matches!(&p, P::PkGet { key, .. } if key.len() == 2),
        "{p:?}"
    );
    // Its values are the same without the modifier of its type, but not with another.
    for (of, keyed) in [
        ("v::varchar", true),
        ("(v::varchar)::text", true),
        ("v::varchar(8)", false),
    ] {
        let get = format!("select m from n where c = '10/8' and {of} = 'a'");
        let p = body(&get, PlanSettings::default());
        assert_eq!(matches!(&p, P::PkGet { .. }), keyed, "{p:?}");
    }
    let range = "select m from n where c < inet '10.0.0.1/8'";
    let p = body(range, PlanSettings::default());
    assert!(
        matches!(&p, P::IndexScan { hi: Some(h), .. } if !h.inclusive),
        "{p:?}"
    );
    let join = "select a.m from n a join n b on a.c = b.c and a.v = b.v and a.m = b.m";
    let p = body(join, PlanSettings::default());
    assert!(
        matches!(&p, P::HashJoin { keys, .. } if keys.len() == 3),
        "{p:?}"
    );
    // Its text is another value.
    let p = body(
        "select m from n where c::text = '10.0.0.0/8'",
        PlanSettings::default(),
    );
    assert!(matches!(&p, P::SeqScan { .. }), "{p:?}");
}
