//! What a table keeps of its `CHECK` constraints.

use super::*;

fn checks(body: &str) -> SqlResult<Vec<(String, String, bool)>> {
    let Utility::CreateTable(t) = ok(&format!("create table t ({body})")) else {
        panic!()
    };
    let mut n = t.read()?;
    n.settle("public", <&Style>::default(), Some(0), &mut named)?;
    let kept = n.checks.into_iter();
    Ok(kept.map(|c| (c.name, c.expr, c.no_inherit)).collect())
}

fn text(condition: &str) -> String {
    let body = format!("a int, b text, d date, e int[], f bool, check ({condition})");
    let mut c = checks(&body).expect(condition);
    c.remove(0).1
}

#[test]
fn a_check_keeps_its_text_and_gets_a_name() {
    let c = |name: &str, expr: &str, no_inherit| (name.into(), expr.into(), no_inherit);
    assert_eq!(
        checks(
            "a int check (a > 0) constraint k check (a < 9) no inherit, check (a <> b), b int,
             check (true)"
        ),
        Ok(vec![
            c("a_check0", "a > 0", false),
            c("k", "a < 9", true),
            c("t_check2", "a <> b", false),
            c("t_check3", "true", false),
        ])
    );
}

#[test]
fn the_text_means_the_same_whatever_becomes_of_the_table_and_the_session() {
    for (given, kept) in [
        ("t.a > public.t.a - 1", "a > (a - 1)"),
        ("t.\"b\" in ('x', t.b)", "b IN ('x', b)"),
        ("d > 'today'", "d > '2000-01-01'"),
        (
            "d between '1/2/2003' and '2003-01-03'",
            "d BETWEEN '2003-01-02' AND '2003-01-03'",
        ),
        ("f = 't' or f = 'f'", "f = 'true' OR f = 'false'"),
        (
            "case t.a when 1 then t.f else t.e[t.a] = 2 end",
            "CASE a WHEN 1 THEN f ELSE e[a] = 2 END",
        ),
        (
            "coalesce(t.a, 1) = greatest(t.a, length(t.b))",
            "COALESCE(a, 1) = GREATEST(a, length(b))",
        ),
        (
            "(t.f is not true) is null and not t.f",
            "f IS NOT TRUE IS NULL AND NOT f",
        ),
        ("array[t.a, 1] = t.e[t.a:2]", "ARRAY[a, 1] = e[a:2]"),
        ("t.a::text = t.b", "a::text = b"),
    ] {
        assert_eq!(text(given), kept, "{given}");
    }
}

#[test]
fn a_check_that_postgres_refuses_is_refused_alike() {
    for (body, code, message) in [
        (
            "a int check (a)",
            "42804",
            "argument of CHECK must be type boolean, not type integer",
        ),
        (
            "a int check (b > 0)",
            "42703",
            "column \"b\" does not exist",
        ),
        (
            "a int check (u.a > 0)",
            "42P01",
            "missing FROM-clause entry for table \"u\"",
        ),
        (
            "a int check (a > (select 1))",
            "0A000",
            "cannot use subquery in check constraint",
        ),
        (
            "a int check (sum(a) > 0)",
            "42803",
            "aggregate functions are not allowed in check constraints",
        ),
        (
            "a int constraint k check (a > 0), constraint k check (a < 0)",
            "42710",
            "check constraint \"k\" already exists",
        ),
    ] {
        let e = checks(body).expect_err(body);
        assert_eq!(
            (&*e.code.to_string(), &*e.message),
            (code, message),
            "{body}"
        );
    }
}
