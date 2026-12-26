//! What is said of rows and costs, computed by hand from Postgres's formulas.

use pscale_exec::expr::{BinaryOp, Expr as X, UnaryOp};
use pscale_exec::plan::SetCall;
use pscale_exec::sets::{Members, Part, SetFunc};
use pscale_exec::types::{Datum, Field, SqlType, TypeKind};

use super::*;
use crate::catalog::{Catalog, ColumnStats, MemCatalog};
use crate::plan::table_ref;

const WHOLE: Members = Members {
    part: Part::Pairs,
    binary: true,
    text: false,
};

const TABLE_ROWS: f64 = 10_000.0;

/// A table of 10,000 rows and columns of 4 bytes: a key, one of 50 values, one of a value for every
/// other row, and one of which nothing is known.
fn table() -> (Tables, TableRef) {
    let mut c = MemCatalog::new();
    c.apply_ddl("create table t (a int4 primary key, b int4, c int4, d int4)")
        .expect("ddl");
    let mut def = (*c.table("public", "t").expect("table")).clone();
    for (column, n_distinct) in [(1, 50.0), (2, -0.5)] {
        def.columns[column].stats = Some(ColumnStats {
            null_frac: 0.0,
            n_distinct,
        });
    }
    let table = table_ref(&def).expect("table");
    (
        Tables::from([(table.id, (Arc::new(def), Some(TABLE_ROWS)))]),
        table,
    )
}

fn number(n: i32) -> X {
    X::Literal {
        value: Datum::Int4(n),
        ty: SqlType::of(TypeKind::Int4),
    }
}

fn binary(op: BinaryOp, left: X, right: X) -> X {
    X::Binary {
        op,
        left: Box::new(left),
        right: Box::new(right),
    }
}

fn unary(op: UnaryOp, arg: X) -> X {
    X::Unary {
        op,
        arg: Box::new(arg),
    }
}

fn near(got: f64, want: f64, what: &str) {
    let off = (got - want).abs();
    assert!(
        off < 1e-9 * want.abs().max(1.0),
        "{what}: {got}, not {want}"
    );
}

#[test]
fn conditions_keep_what_postgres_takes_without_statistics() {
    let (tables, table) = table();
    let is = |column: usize| binary(BinaryOp::Eq, X::Column(column), number(1));
    let null = X::Literal {
        value: Datum::Null,
        ty: SqlType::of(TypeKind::Bool),
    };
    for (what, e, part) in [
        ("a key", is(0), 1.0 / TABLE_ROWS),
        ("one of 50", is(1), 0.02),
        ("one of a part of the rows", is(2), 1.0 / 5_000.0),
        ("one of nobody knows how many", is(3), 0.005),
        (
            "the constant first",
            binary(BinaryOp::Eq, number(1), X::Column(1)),
            0.02,
        ),
        (
            "no column",
            binary(BinaryOp::Eq, number(1), number(2)),
            0.005,
        ),
        ("both", X::And(vec![is(1), is(3)]), 0.02 * 0.005),
        ("either", X::Or(vec![is(1), is(3)]), 1.0 - 0.98 * 0.995),
        ("not", unary(UnaryOp::Not, is(1)), 0.98),
        ("null", unary(UnaryOp::IsNull, X::Column(3)), 0.005),
        ("not null", unary(UnaryOp::IsNotNull, X::Column(3)), 0.995),
        ("true", unary(UnaryOp::IsTrue, X::Column(3)), 0.5),
        (
            "other",
            binary(BinaryOp::Ne, X::Column(3), number(1)),
            0.995,
        ),
        (
            "less",
            binary(BinaryOp::Lt, X::Column(3), number(1)),
            1.0 / 3.0,
        ),
        (
            "like",
            binary(BinaryOp::Like, X::Column(3), number(1)),
            0.005,
        ),
        (
            "ilike",
            binary(BinaryOp::ILike, X::Column(3), number(1)),
            0.005,
        ),
        (
            "a list",
            X::InList {
                arg: Box::new(X::Column(3)),
                list: vec![number(1); 3],
                negated: false,
            },
            0.015,
        ),
        ("null for all", null, 0.0),
        ("a column", X::Column(3), 0.5),
        ("a number", number(1), 0.5),
    ] {
        near(
            selectivity(&tables, Some(&table), TABLE_ROWS, &e),
            part,
            what,
        );
    }
    // Of rows that are no table's.
    near(selectivity(&tables, None, 100.0, &is(1)), 0.005, "no table");
}

#[test]
fn a_column_has_no_more_values_than_rows() {
    let (tables, table) = table();
    let of = |column, rows| distinct(&tables, &table, column, rows);
    near(of(0, 0.0), 1.0, "a key of no rows");
    near(of(0, 30.0), 30.0, "a key");
    near(of(1, 30.0), 50.0, "as counted");
    near(of(2, 30.0), 15.0, "a part");
    near(of(2, 1.0), 1.0, "a part of one");
    near(of(3, 30.0), 30.0, "unknown, of few");
    near(of(3, 3_000.0), 200.0, "unknown, of many");
    // None is what `ANALYZE` writes when it could not tell.
    let mut def = (*tables[&table.id].0).clone();
    def.columns[3].stats = Some(ColumnStats {
        null_frac: 1.0,
        n_distinct: 0.0,
    });
    let tables = Tables::from([(table.id, (Arc::new(def), Some(TABLE_ROWS)))]);
    let none = distinct(&tables, &table, 3, 3_000.0);
    near(none, 200.0, "told to be unknown");
}

#[test]
fn scans_cost_their_pages_and_rows() {
    let (tables, table) = table();
    // 10,000 rows of 44 bytes in pages of 8,168.
    near(pages(&table, TABLE_ROWS), 54.0, "pages");
    let is = binary(BinaryOp::Eq, X::Column(1), number(1));
    let all = Cost::scan(&tables, &table, &[]);
    near(all.total, 54.0 + 100.0, "all");
    near(all.rows, TABLE_ROWS, "all rows");
    let some = Cost::scan(&tables, &table, &[is.clone(), is.clone()]);
    near(some.total, 54.0 + 10_000.0 * 0.015, "some");
    near(some.rows, 4.0, "some rows");
    // log2(10,000) is 13.3.
    let descent = 0.005 * 14.0 * 0.0025 + 0.15;
    let one = Cost::index(&tables, (&table, true), std::slice::from_ref(&is), &[]);
    near(one.startup, descent, "one: startup");
    near(one.total, descent + 4.0 * 2.0 + 0.0175, "one");
    near(one.rows, 1.0, "one row");
    let more = Cost::index(
        &tables,
        (&table, false),
        std::slice::from_ref(&is),
        std::slice::from_ref(&is),
    );
    near(more.total, descent + 4.0 * 55.0 + 200.0 * 0.02, "more");
    near(more.rows, 4.0, "more rows");
}

#[test]
fn nodes_add_what_they_do() {
    let of = |startup, total, rows| Cost {
        startup,
        total,
        rows,
        width: 0.0,
    };
    let c = of(1.0, 10.0, 400.0);
    for (what, got, want) in [
        (
            "each",
            c.for_each(of(2.0, 3.0, 5.0)),
            of(3.0, 1230.0, 2000.0),
        ),
        ("unique", c.unique(3), of(1.0, 13.0, 200.0)),
        (
            "few unique",
            of(1.0, 2.0, 8.0).unique(1),
            of(1.0, 2.02, 8.0),
        ),
        ("grouped", c.grouped(1, 2), of(13.0, 15.0, 200.0)),
        ("one group", c.grouped(0, 2), of(12.0, 12.01, 1.0)),
        ("projected", c.projected(4), of(1.0, 14.0, 400.0)),
        ("windowed", c.windowed(1, 1), of(1.0, 16.0, 400.0)),
        ("filtered", c.filtered(2), of(1.0, 12.0, 100.0)),
        ("times", c.times(0.5), of(1.0, 12.0, 200.0)),
        ("kept", c.kept(2.0), of(0.0, 16.0, 800.0)),
        (
            "repeated",
            c.repeated(of(0.0, 1.0, 2.0)),
            of(1.0, 24.2, 420.0),
        ),
        (
            "limited",
            c.limited(Some(100.0), None),
            of(1.0, 3.25, 100.0),
        ),
        (
            "skipped",
            c.limited(None, Some(300.0)),
            of(7.75, 10.0, 100.0),
        ),
        (
            "asked",
            of(0.0, 2.0, 1.0).asked(3.0, c),
            of(1.0, 6.0, 400.0),
        ),
        ("asked for much", of(0.0, 2.0, 1.0).asked(9.0, c), c),
        // Of 402 rows each is hashed; else each of the 800 pairs is tested.
        (
            "hashed",
            c.joined(of(1.0, 2.0, 2.0), 1, 0, 7.0),
            of(3.0, 13.075, 7.0),
        ),
        (
            "nested",
            c.joined(of(1.0, 2.0, 2.0), 0, 2, 7.0),
            of(2.0, 16.07, 7.0),
        ),
        (
            "tested by nothing",
            c.joined(of(1.0, 2.0, 2.0), 0, 0, 7.0),
            of(2.0, 14.07, 7.0),
        ),
    ] {
        near(got.startup, want.startup, &format!("{what}: startup"));
        near(got.total, want.total, &format!("{what}: total"));
        near(got.rows, want.rows, &format!("{what}: rows"));
    }
}

#[test]
fn a_row_is_as_wide_as_postgres_takes_its_types_to_be() {
    let of = SqlType::of;
    let bits = |kind, typmod| SqlType { kind, typmod };
    // As Postgres 17.12 says of a table with a column of each.
    for (ty, bytes) in [
        (of(TypeKind::Int8), 8.0),
        (of(TypeKind::Text), 32.0),
        (of(TypeKind::Varchar), 32.0),
        (of(TypeKind::Bpchar), 32.0),
        (of(TypeKind::Numeric), 32.0),
        (of(TypeKind::Varbit), 32.0),
        (SqlType::varchar(1), 8.0),
        (SqlType::varchar(7), 32.0),
        (SqlType::varchar(8), 34.0),
        (SqlType::varchar(20), 58.0),
        (SqlType::varchar(100), 218.0),
        (SqlType::varchar(248), 514.0),
        (SqlType::varchar(249), 516.0),
        (SqlType::varchar(1000), 516.0),
        (SqlType::bpchar(1), 8.0),
        (SqlType::bpchar(10), 44.0),
        (SqlType::bpchar(400), 1604.0),
        (SqlType::numeric(1, 0), 10.0),
        (SqlType::numeric(10, 2), 16.0),
        (SqlType::numeric(200, 3), 71.0),
        (bits(TypeKind::Bit, 9), 10.0),
        (bits(TypeKind::Bit, 1000), 82.0),
        (bits(TypeKind::Varbit, 9000), 516.0),
    ] {
        let one = Field::new("x", ty, true);
        near(width(std::slice::from_ref(&one)), bytes, &format!("{ty:?}"));
        near(
            width(&[one.clone(), one]),
            2.0 * bytes,
            &format!("two of {ty:?}"),
        );
    }
}

#[test]
fn functions_give_the_rows_that_postgres_expects() {
    let big = |n| X::Literal {
        value: Datum::Int8(n),
        ty: SqlType::of(TypeKind::Int8),
    };
    let series = SetFunc::Series(TypeKind::Int8);
    for (what, func, args, rows) in [
        ("a value", SetFunc::Row, vec![number(1)], 1.0),
        ("a series", series, vec![big(3), big(12)], 10.0),
        ("of int4", series, vec![number(3), number(12)], 10.0),
        ("an empty one", series, vec![big(3), big(1)], 1.0),
        (
            "one of unknown ends",
            series,
            vec![big(3), X::Column(0)],
            1000.0,
        ),
        ("elements", SetFunc::Unnest, vec![X::Column(0)], 10.0),
        (
            "members",
            SetFunc::Members(WHOLE),
            vec![X::Column(0)],
            100.0,
        ),
        ("words", SetFunc::Split, vec![X::Column(0)], 1000.0),
    ] {
        let cols = Vec::new();
        near(set_rows(&SetCall { func, args, cols }), rows, what);
    }
}
