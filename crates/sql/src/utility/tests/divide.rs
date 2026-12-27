//! Partitions as written.

use pscale_exec::divide::Share;

use super::*;

fn table(sql: &str) -> CreateTable {
    match ok(sql) {
        Utility::CreateTable(c) => *c,
        other => panic!("{other:?}"),
    }
}

/// What it is divided by, or the error with its position.
fn by(sql: &str) -> Result<Option<Vec<usize>>, (SqlState, String, Option<u32>)> {
    let t = table(sql);
    let new = t.read().expect(sql);
    new.divided_by()
        .map_err(|e| (e.code, e.message, e.position))
}

#[test]
fn a_table_is_divided_by_columns() {
    assert_eq!(by("create table t (a int, b int)"), Ok(None));
    let two = by("create table t (a int, b text, c uuid) partition by hash (c, b)");
    assert_eq!(two, Ok(Some(vec![2, 1])));
}

#[test]
fn a_key_that_postgres_refuses_is_refused_in_its_words() {
    let undefined = "column \"nope\" named in partition key does not exist".to_string();
    assert_eq!(
        by("create table t (a int) partition by hash (nope)"),
        Err((SqlState::UNDEFINED_COLUMN, undefined, Some(43)))
    );
    let system = "cannot use system column \"ctid\" in partition key".to_string();
    assert_eq!(
        by("create table t (a int) partition by hash (ctid)"),
        Err((SqlState::INVALID_OBJECT_DEFINITION, system, Some(43)))
    );
    let json = "data type json has no default operator class for access method \"hash\"";
    assert_eq!(
        by("create table t (a json) partition by hash (a)"),
        Err((SqlState::UNDEFINED_OBJECT, json.to_string(), None))
    );
    let many = format!(
        "create table t (a int) partition by hash ({})",
        vec!["a"; 33].join(",")
    );
    let too_many = "cannot partition using more than 32 columns".to_string();
    assert_eq!(by(&many), Err((SqlState::TOO_MANY_COLUMNS, too_many, None)));
}

#[test]
fn what_is_not_supported_of_a_key_is_said() {
    for (key, what) in [
        ("range (a)", "PARTITION BY RANGE"),
        ("list (a)", "PARTITION BY LIST"),
        ("hash ((a + 1))", "an expression in a partition key"),
        ("hash (b collate \"C\")", "COLLATE in a partition key"),
        ("hash (a int4_ops)", "an operator class in a partition key"),
        ("hash (j)", "a partition key of this type"),
        ("hash (l)", "a partition key of this type"),
    ] {
        let sql = format!("create table t (a int, b text, j jsonb, l int[]) partition by {key}");
        let expected = SqlError::unsupported(what);
        let (code, message, _) = by(&sql).expect_err(key);
        assert_eq!((code, message), (expected.code, expected.message));
    }
}

fn share(bound: &str) -> Result<Share, String> {
    let t = table(&format!("create table c partition of s.p {bound}"));
    let (parent, bound) = t.partition_of().unwrap().unwrap();
    assert_eq!(parent.to_string(), "s.p");
    bound.share().map_err(|e| e.message)
}

#[test]
fn a_partition_has_a_share_of_its_table() {
    let of = |modulus, remainder| Ok(Share { modulus, remainder });
    let with = |m, r| share(&format!("for values with (modulus {m}, remainder {r})"));
    assert_eq!(with(4, 3), of(4, 3));
    assert_eq!(with(1, 0), of(1, 0));
    let zero = "modulus for hash partition must be an integer value greater than zero";
    assert_eq!(with(0, 0), Err(zero.into()));
    let less = "remainder for hash partition must be less than modulus";
    assert_eq!(with(4, 4), Err(less.into()));
    let other = "invalid bound specification for a hash partition";
    assert_eq!(share("for values in (1)"), Err(other.into()));
    let default = "a hash-partitioned table may not have a default partition";
    assert_eq!(share("default"), Err(default.into()));
    assert_eq!(table("create table c (a int)").partition_of(), Ok(None));
}

#[test]
fn a_partition_is_defined_by_its_table_alone() {
    let read = |rest: &str, around: &str| {
        let bound = "for values with (modulus 1, remainder 0)";
        let t = table(&format!(
            "create table c partition of p {around} {bound} {rest}"
        ));
        t.read_partition().map_err(|e| e.message)
    };
    assert_eq!(read("", ""), Ok(None));
    assert_eq!(
        read("with (pscale.group = 3, fillfactor = 70)", ""),
        Ok(Some(Lies::In(3)))
    );
    let refused = |what| Err(SqlError::unsupported(what).message);
    let own = "PARTITION OF with columns or constraints of its own";
    assert_eq!(read("", "(a default 1)"), refused(own));
    let nested = "a partition that has partitions";
    assert_eq!(read("partition by hash (a)", ""), refused(nested));
    assert_eq!(read("with (x = 1)", ""), refused("this storage parameter"));
    assert_eq!(read("tablespace s", ""), refused("TABLESPACE"));
    assert_eq!(read("using heap", ""), refused("USING an access method"));
}

#[test]
fn a_partition_is_attached_and_detached() {
    let step = |sql: &str| match ok(sql) {
        Utility::AlterTable(a) => (a.of, a.table.only, a.of_tables, a.steps[0].1.clone()),
        other => panic!("{other:?}"),
    };
    let attach = "alter table only t attach partition s.u for values with (modulus 4, remainder 3)";
    let (of, only, called, action) = step(attach);
    assert_eq!(
        (of, only, called),
        (Kind::Table, true, Some("ATTACH PARTITION"))
    );
    let Action::Attach(part, Some(bound)) = action else {
        panic!("{action:?}")
    };
    assert_eq!((part.schema.as_deref(), &*part.name), (Some("s"), "u"));
    let share = Share {
        modulus: 4,
        remainder: 3,
    };
    assert_eq!(bound.share(), Ok(share));
    let (of, _, _, action) = step("alter index i attach partition j");
    assert_eq!(of, Kind::Index);
    assert!(matches!(&action, Action::Attach(n, None) if n.name == "j"));
    for (sql, how) in [
        ("", Detached::Plain),
        (" concurrently", Detached::Concurrently),
        (" finalize", Detached::Finalize),
    ] {
        let (_, _, _, action) = step(&format!("alter table t detach partition u{sql}"));
        assert!(matches!(&action, Action::Detach(n, h) if n.name == "u" && *h == how));
    }
}
