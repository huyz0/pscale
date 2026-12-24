//! Orders that a scan gives by itself: when the sort goes, and which way the scan then goes.

use pscale_exec::plan::PhysicalPlan as P;

use super::PlanSettings;

/// How `sql` reads its table: whether it still sorts, the index if there is one, whether backward,
/// and whether without nulls.
fn way(sql: &str) -> (bool, String, bool, bool) {
    let mut c = crate::MemCatalog::new();
    c.apply_ddl(
        "create table t (id int4 primary key, a int4, b int4, n int4 not null, v varchar(9)); \
         create index t_a on t (a); create index t_b_a on t (b, a); create index t_n on t (n); \
         create index t_v on t (v); create unique index t_u on t (n, a); \
         create table k (p int4, q int4, r int4, primary key (p, q)); create index k_r on k (p, r); \
         create table m (p int4, q int4, r int4, u int4, w int4, primary key (p, q)); \
         create index m_r on m (p, r); create index m_u on m (u); create index m_r_u on m (p, r, u)",
    )
    .expect("ddl");
    let b = crate::bind_sql(&c, &crate::Settings::default(), sql, &[]).expect("binds");
    let plan = super::plan_with(&b, &PlanSettings::default()).expect("plans");
    let mut sorts = false;
    let mut p = &plan.root;
    loop {
        sorts |= matches!(p, P::Sort { .. });
        p = match p {
            P::SeqScan { .. } => return (sorts, "-".into(), false, false),
            P::PkGet { .. } => return (sorts, "get".into(), false, false),
            P::IndexProbe {
                index, backward, ..
            } => {
                return (sorts, format!("{} keys", index.name), *backward, false);
            }
            P::IndexScan {
                index,
                backward,
                not_null,
                ..
            } => return (sorts, index.name.clone(), *backward, *not_null),
            p => p.children()[0],
        };
    }
}

#[test]
fn an_order_that_an_index_has_needs_no_sort() {
    for (sql, index, backward) in [
        // The rows are in the primary key's order.
        ("select * from t order by id", "-", false),
        ("select * from t order by id desc", "t_pkey", true),
        (
            "select * from t where v = 'a' or n > 3 order by id desc",
            "t_pkey",
            true,
        ),
        ("select * from t order by id, a desc, v", "-", false),
        (
            "select * from t where id > 5 order by id desc",
            "t_pkey",
            true,
        ),
        ("select * from t where id = 5 order by v", "get", false),
        (
            "select * from t where id in (1, 2) order by id desc",
            "t_pkey keys",
            true,
        ),
        // Another index's, whose entries end with the key.
        ("select * from t order by a limit 3", "t_a", false),
        ("select * from t order by a desc limit 3", "t_a", true),
        ("select * from t order by a, id, v limit 3", "t_a", false),
        (
            "select * from t order by a, a desc, id limit 3",
            "t_a",
            false,
        ),
        ("select * from t order by b, a, id limit 3", "t_b_a", false),
        ("select * from t order by v desc limit 3", "t_v", true),
        ("select * from t where a > 3 order by a", "t_a", false),
        ("select * from t where a = 3 order by id desc", "t_a", true),
        ("select * from t where a = 3 order by a, id", "t_a", false),
        ("select * from t where b = 3 order by a desc", "t_b_a", true),
        (
            "select * from t where b = 3 order by b, a desc, id desc",
            "t_b_a",
            true,
        ),
        (
            "select * from t where b in (3, 4) order by b desc, a desc",
            "t_b_a keys",
            true,
        ),
        // No null is there to come first or last.
        (
            "select * from t order by n desc nulls last limit 3",
            "t_n",
            true,
        ),
        (
            "select * from t where a > 3 order by a desc nulls last",
            "t_a",
            true,
        ),
        // A row for a few of the key, or for a parameter's worth.
        (
            "select * from k where p = 1 order by r limit 9",
            "k_r",
            false,
        ),
        (
            "select * from k where p = 1 and q > 0 order by r limit 9",
            "k_r",
            false,
        ),
        (
            "select * from t order by a limit 9000 offset 1000",
            "t_a",
            false,
        ),
    ] {
        assert_eq!(way(sql), (false, index.into(), backward, false), "{sql}");
    }
    let (sql, limited) = (
        "select * from t where a is not null order by a desc nulls last",
        " limit 3",
    );
    assert_eq!(
        way(&format!("{sql}{limited}")),
        (false, "t_a".into(), true, true)
    );
}

#[test]
fn an_order_no_index_has_is_sorted() {
    for (sql, index) in [
        ("select * from t order by a nulls first limit 3", "-"),
        ("select * from t order by a desc nulls last limit 3", "-"),
        ("select * from t order by b, a desc limit 3", "-"),
        ("select * from t order by id, a, b limit 3", ""),
        ("select * from t order by b, id limit 3", "-"),
        ("select * from t order by a + 1 limit 3", "-"),
        ("select * from t order by n, a, id limit 3", "-"),
        (
            "select * from t where b in (3, 4) order by a limit 3",
            "t_b_a keys",
        ),
        // Reading each row by its key costs more than sorting many.
        ("select * from t order by a", "-"),
        ("select * from t order by a limit 9000 offset 1001", "-"),
        ("select * from t order by a offset 3", "-"),
        // Few rows may meet the condition: all might be read by key.
        (
            "select * from t where n > 5 and v > 'a' order by a limit 3",
            "t_n",
        ),
        ("select * from t where b + 1 = 5 order by a limit 3", "-"),
        ("select a from t group by a order by a limit 3", "-"),
    ] {
        let got = way(sql);
        if index.is_empty() {
            assert!(!got.0, "the key comes first: {sql}");
        } else {
            assert_eq!(got, (true, index.into(), false, false), "{sql}");
        }
    }
}

#[test]
fn the_first_and_the_last_value_are_read_from_an_index() {
    for (sql, index, backward, not_null) in [
        ("select min(id) from t", "t_pkey", false, false),
        ("select max(id) from t", "t_pkey", true, false),
        (
            "select max(id) + 1 from t where v = 'x'",
            "t_v",
            true,
            false,
        ),
        ("select min(a) from t", "t_a", false, true),
        ("select max(a) from t", "t_a", true, true),
        ("select max(v) from t", "t_v", true, true),
        ("select max(a) from t where b = 4", "t_b_a", true, true),
        ("select max(a) from t where a < 4", "t_a", true, false),
        ("select max(r) from k where p = 1", "k_r", true, true),
    ] {
        assert_eq!(way(sql), (false, index.into(), backward, not_null), "{sql}");
    }
    // One row is enough only where nothing else is asked of the others.
    let limited = |sql: &str| {
        let mut c = crate::MemCatalog::new();
        c.apply_ddl("create table t (id int4 primary key, a int4)")
            .expect("ddl");
        let b = crate::bind_sql(&c, &crate::Settings::default(), sql, &[]).expect("binds");
        let plan = super::plan_with(&b, &PlanSettings::default()).expect("plans");
        format!("{:?}", plan.root).contains("Limit")
    };
    assert!(limited("select max(id) from t"));
    for sql in [
        "select max(id), count(*) from t",
        "select sum(id) from t",
        "select max(id) from t group by a",
        "select max(id) filter (where a = 1) from t",
        "select max(a) from t",
        "select max(id + 1) from t",
    ] {
        assert!(!limited(sql), "{sql}");
    }
}

/// Rows are read in order for a few of them only if none of those read has to be dropped, or no
/// other index narrows them as much.
#[test]
fn a_condition_with_an_index_comes_before_an_order() {
    for (sql, sorts, index) in [
        (
            "select * from m where p = 1 order by r limit 20",
            false,
            "m_r",
        ),
        (
            "select * from m where p = 1 and w = 5 order by r limit 20",
            false,
            "m_r",
        ),
        (
            "select * from m where p = 1 and u = 5 order by r limit 20",
            true,
            "m_u",
        ),
        ("select max(r) from m where p = 1 and u = 5", false, "m_u"),
        // A range with one end keeps many rows, one with two ends few.
        (
            "select * from m where p = 1 and r > 5 order by q limit 20",
            false,
            "m_pkey",
        ),
        (
            "select * from m where p = 1 and r > 5 and r < 9 order by q limit 20",
            true,
            "m_r",
        ),
        ("select max(r) from m where p = 1", false, "m_r"),
    ] {
        let (sorted, by, ..) = way(sql);
        assert_eq!((sorted, &*by), (sorts, index), "{sql}");
    }
}

/// Every row makes such a call, so none may be left out.
#[test]
fn a_volatile_call_keeps_the_rows_of_min_and_max() {
    let sql = "select max(id) from (select id, random() as x from t) s";
    assert_eq!(way(sql).1, "-");
    let sql = "select max(id) from (select id, a as x from t) s";
    assert_eq!(way(sql).1, "t_pkey");
}

/// The indexes that the members of a sorted union are read by, `sort` for one that is read whole.
fn members(sql: &str) -> Vec<String> {
    let mut c = crate::MemCatalog::new();
    c.apply_ddl(
        "create table t (id int4 primary key, a int4, b int4); create index t_a on t (a); \
         create table u (x int8 not null, y int4); create index u_x on u (x)",
    )
    .expect("ddl");
    let b = crate::bind_sql(&c, &crate::Settings::default(), sql, &[]).expect("binds");
    let plan = super::plan_with(&b, &PlanSettings::default()).expect("plans");
    let mut p = &plan.root;
    while !matches!(p, P::Append { .. }) {
        p = p.children()[0];
    }
    let P::Append { inputs, .. } = p else {
        unreachable!("found above")
    };
    let way = |mut p: &P| {
        let limited = matches!(p, P::Limit { .. });
        while !p.children().is_empty() {
            assert!(!matches!(p, P::Sort { .. }), "{p:?}");
            p = p.children()[0];
        }
        match p {
            P::IndexScan { index, .. } if limited => index.name.clone(),
            _ => "sort".to_owned(),
        }
    };
    inputs.iter().map(way).collect()
}

#[test]
fn the_first_rows_of_a_sorted_union_are_the_first_of_each_member() {
    let one = |tail: &str| {
        members(&format!(
            "select id, a from t union all select a, b from t union all select b, id from t {tail}"
        ))
    };
    assert_eq!(one("order by id limit 5"), ["t_pkey", "t_a", "sort"]);
    assert_eq!(
        one("order by id limit 5 offset 2"),
        ["t_pkey", "t_a", "sort"]
    );
    // All rows are read, or nobody knows how many before it runs.
    assert_eq!(one("order by id"), ["sort"; 3]);
    assert_eq!(one("order by id offset 5"), ["sort"; 3]);
    assert_eq!(one("order by id limit null offset 2"), ["sort"; 3]);
    assert_eq!(one("order by id limit 5 offset $1"), ["sort"; 3]);
    assert_eq!(one("limit 5"), ["sort"; 3]);
    // A union without `ALL` groups them all.
    let sql = "select id from t union select x from u order by 1 limit 2";
    assert_eq!(members(sql), ["sort"; 2]);
    // A member that is cast to the type of the others is read whole.
    let sql = "select id from t union all select x from u order by 1 desc nulls last limit 2";
    assert_eq!(members(sql), ["sort", "u_x"]);
}
