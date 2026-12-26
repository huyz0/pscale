//! What a constant on one side of a join says of the other.

use pscale_exec::plan::PhysicalPlan as P;

use super::PlanSettings;
use super::tests::{on_a_deep_stack, root};

/// The tables of `sql`'s plan that a condition of constants finds or tests the rows of, a `*` after those
/// that nothing does.
fn told(sql: &str) -> String {
    fn go(p: &P, into: &mut Vec<String>) {
        let mut add = |name: &str, tested| {
            into.push(name.to_owned() + if tested { "" } else { "*" });
        };
        match p {
            P::SeqScan { table, filter, .. } => add(&table.name, filter.is_some()),
            P::IndexScan { table, .. } | P::PkGet { table, .. } | P::IndexProbe { table, .. } => {
                add(&table.name, true);
            }
            _ => {}
        }
        p.children().into_iter().for_each(|c| go(c, into));
    }
    let mut all = Vec::new();
    go(
        &root(sql, PlanSettings::default()).expect("plans"),
        &mut all,
    );
    all.sort();
    all.join(" ")
}

#[test]
fn a_constant_crosses_an_equality() {
    for (sql, want) in [
        ("select 1 from t join u on b = x where b = 3", "t u"),
        ("select 1 from t join u on b = x where 3 = x", "t u"),
        ("select 1 from t, u where x = b and b = $1", "t u"),
        // Of the text of either.
        ("select 1 from s join t on v = c where v = 'a'", "s t"),
        ("select 1 from s join t on v = c where c = 'a'", "s t"),
        // From one to the next, whichever are joined first.
        (
            "select 1 from u join (t join k on b = p) on x = b where q = 1 and r = 2 and p = 3",
            "k t u",
        ),
        (
            "select 1 from (u join t on x = b) join k on b = p where p = 3",
            "k t u",
        ),
        (
            "select 1 from u join (select p + 0 as n, p from k where p = 3) k on x = k.p",
            "k u",
        ),
        // Through what groups, orders and unites.
        (
            "select 1 from u join (select b, count(*) from t group by b) t on x = b where x = 3",
            "t u",
        ),
        (
            "select 1 from u join (select b from t union all select p from k) v on x = v.b where v.b = 3",
            "k t u",
        ),
        // A cached plan may be of other literals.
        (
            "select 1 from u join (select b from t where b = 3 union all select p from k where p = 3) v on x = v.b",
            "k t u*",
        ),
        (
            "select 1 from u join (select b from t where b = 3 union all select p from k where p = 4) v on x = v.b",
            "k t u*",
        ),
        (
            "select 1 from u join (select b from t where b = 3 order by a limit 5) t on x = b",
            "t u",
        ),
        // What is made of a column, of one side: the other is told, and of integers of other sizes.
        (
            "select 1 from t join (select x::int8 as y from u) u on b = y where b = 3",
            "t u",
        ),
        (
            "select 1 from t join u on b = x + b % 1 where x + b % 1 = 3",
            "t* u*",
        ),
        // Of a column that is a constant below, whose filter leaves nothing to see.
        (
            "select 1 from t join (select 1 as n, 1 as m from u) u on a = n and b = n and b = m where a = 1",
            "t u",
        ),
        (
            "select 1 from t join (select 1 as n, 1 as m, y from u union all select 2, 2, y from u) u \
             on a = n and b = n and b = m where a = 1",
            "t u",
        ),
        // No constant, and no equality.
        ("select 1 from t join u on b = x where b > 3", "t u*"),
        ("select 1 from t join u on b < x where b = 3", "t u*"),
        ("select 1 from t join u on b = x + 1 where b = 3", "t u*"),
        ("select 1 from t join u on b = x where b = a", "t u*"),
        (
            "select 1 from t join u on b = x where b = (random() * 5)::int",
            "t u*",
        ),
        (
            "select 1 from t join u on b = x where b = 3 or b = 4",
            "t u*",
        ),
    ] {
        assert_eq!(told(sql), want, "{sql}");
    }
}

#[test]
fn an_outer_join_tells_the_side_whose_rows_may_be_missing() {
    for (sql, want) in [
        ("select 1 from t left join u on b = x where b = 3", "t u"),
        ("select 1 from u right join t on b = x where b = 3", "t u"),
        // Not the other way: rows without a match are wanted.
        (
            "select 1 from t left join (select x from u where x = 3) u on b = x",
            "t* u",
        ),
        // Nor does what is told of it hold above.
        (
            "select 1 from (t left join u on b = x and x = 3) left join k on p = x",
            "k* t* u",
        ),
        // Where a row without a match is not wanted, it is an inner join.
        (
            "select 1 from (t left join u on b = x and x = 3) join k on p = x where p > 0",
            "k t u",
        ),
        (
            "select 1 from t where b = 3 and exists (select 1 from u where x = b)",
            "t u",
        ),
        (
            "select 1 from t where exists (select 1 from u where x = b and x = 3)",
            "t u",
        ),
        (
            "select 1 from t where b = 3 and not exists (select 1 from u where x = b)",
            "t u",
        ),
        (
            "select 1 from t where not exists (select 1 from u where x = b and x = 3)",
            "t* u",
        ),
        // A null among all of them decides.
        (
            "select 1 from t where b = 3 and b not in (select x from u)",
            "t u*",
        ),
    ] {
        assert_eq!(told(sql), want, "{sql}");
    }
}

/// A side is told once, however often the join is looked at again: that would double the work with each level.
#[test]
fn deep_joins_are_told_once() {
    on_a_deep_stack(|| {
        for kind in ["left join", "join"] {
            let mut sql = "select x as w, x from u".to_owned();
            for _ in 0..20 {
                sql = format!(
                    "select 1 as w, t.a from t {kind} ({sql}) r on t.a = r.w where t.a = 1"
                );
            }
            let all = told(&sql);
            assert_eq!(all.split(' ').count(), 21, "{kind}: {all}");
            assert!(!all.contains('*'), "{kind}: {all}");
        }
    });
}
