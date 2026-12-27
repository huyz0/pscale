use std::sync::Arc;

use pscale_exec::expr::Expr;
use pscale_exec::row::{Lacked, Short, encode};
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::types::{Field, SqlType};

use super::*;

/// A table with a column of each kind, whose rows are stored as `row` makes one.
fn table(kinds: &[TypeKind]) -> TableRef {
    let field = |k: &TypeKind| Field::new("c", SqlType::of(*k), true);
    TableRef {
        id: 9,
        name: "t".into(),
        columns: kinds.iter().map(field).collect(),
        primary_key: vec![0],
        short: None,
        scan: 0,
        heap: 0,
        alias: None,
    }
}

fn row(of: &TableRef, values: &[Datum]) -> Vec<u8> {
    let mut out = Vec::new();
    encode(values, &of.columns[..values.len()], &mut out).unwrap();
    out
}

#[test]
fn numbers_come_in_the_order_of_their_values() {
    let of = |kind, value: Datum| {
        let table = table(&[TypeKind::Text, kind]);
        let row = row(&table, &[Datum::Text("before".into()), value]);
        let all = Included::of(&table, &[1]).unwrap();
        assert_eq!(all.kinds(), [Kind::Ordered]);
        match all.values(&row).unwrap()[..] {
            [Value::Number(n)] => n,
            ref other => panic!("{other:?}"),
        }
    };
    assert_eq!(
        [false, true].map(|b| of(TypeKind::Bool, Datum::Bool(b))),
        [0, 1]
    );
    for n in [i16::MIN, -1, 0, i16::MAX] {
        assert_eq!(of(TypeKind::Int2, Datum::Int2(n)), i64::from(n));
    }
    for n in [i32::MIN, -1, 0, i32::MAX] {
        assert_eq!(of(TypeKind::Int4, Datum::Int4(n)), i64::from(n));
        assert_eq!(of(TypeKind::Date, Datum::Date(n)), i64::from(n));
    }
    for n in [i64::MIN, -1, 0, i64::MAX] {
        assert_eq!(of(TypeKind::Int8, Datum::Int8(n)), n);
        assert_eq!(of(TypeKind::Timestamp, Datum::Timestamp(n)), n);
        assert_eq!(of(TypeKind::TimestampTz, Datum::TimestampTz(n)), n);
    }
    let rising = [
        f64::NEG_INFINITY,
        -1.5,
        -0.0,
        0.0,
        1e-40,
        1.5,
        f64::INFINITY,
        f64::NAN,
    ];
    let eight = rising.map(|x| of(TypeKind::Float8, Datum::Float8(x)));
    let four = rising.map(|x| of(TypeKind::Float4, Datum::Float4(x as f32)));
    for all in [eight, four] {
        assert!(all.is_sorted_by(|a, b| a < b), "{all:?}");
        assert_eq!(all[2..4], [-1, 0]);
    }
    // One that is no number may have a sign.
    assert!(of(TypeKind::Float8, Datum::Float8(-f64::NAN)) < eight[0]);
}

#[test]
fn other_columns_are_there_as_they_are_stored() {
    let kinds = [
        TypeKind::Int4,
        TypeKind::Varchar,
        TypeKind::Uuid,
        TypeKind::Bpchar,
        TypeKind::Interval,
    ];
    let mut table = table(&kinds);
    let texts = ["a", "b  "].map(|s: &str| Datum::Bpchar(s.into()));
    let [short, padded] = texts;
    let old = row(&table, &[Datum::Int4(7)]);
    let new = row(
        &table,
        &[
            Datum::Int4(7),
            Datum::Text("text".into()),
            Datum::Uuid([3; 16]),
            padded,
            Datum::Null,
        ],
    );
    let lacked = |at: usize, value: Datum| {
        let mut out = Vec::new();
        encode(&[value], &table.columns[at..=at], &mut out).unwrap();
        Lacked::of(&out).unwrap()
    };
    let lacked = vec![
        lacked(1, Datum::Text("".into())),
        lacked(2, Datum::Null),
        lacked(3, short),
        Lacked::None,
    ];
    table.short = Some(Arc::new(Short::new(1, lacked).unwrap()));
    let all = Included::of(&table, &[3, 1, 2, 0, 4]).unwrap();
    let kinds = [
        Kind::Kept,
        Kind::Equal,
        Kind::Equal,
        Kind::Ordered,
        Kind::Kept,
    ];
    assert_eq!(all.kinds(), kinds);
    let bytes = |b| Value::Bytes(b);
    let seven = Value::Number(7);
    let want = [
        bytes(b"b  "),
        bytes(b"text"),
        bytes(&[3; 16]),
        seven,
        Value::Null,
    ];
    assert_eq!(all.values(&new).unwrap(), want);
    let want = [bytes(b"a"), bytes(b""), Value::Null, seven, Value::Null];
    assert_eq!(all.values(&old).unwrap(), want);
    assert!(all.values(&new[..9]).is_err());

    let mut said = Vec::new();
    all.write(&mut said);
    for cut in 0..said.len() {
        assert_eq!(Included::read(&mut &said[..cut]), None, "{cut}");
    }
    said.push(b'!');
    let mut rest = &said[..];
    assert_eq!(Included::read(&mut rest), Some(all));
    assert_eq!(rest, b"!");
    // A form that nobody knows yet.
    let last = said.len() - 2;
    said[last] = 8;
    assert_eq!(Included::read(&mut &said[..]), None);
}

#[test]
fn what_rows_lack_may_not_be_long() {
    let of = |n: usize| {
        let mut table = table(&[TypeKind::Int4, TypeKind::Text, TypeKind::Text]);
        let half = |n| {
            let mut out = Vec::new();
            let text = Datum::Text("x".repeat(n).into());
            encode(&[text], &table.columns[1..2], &mut out).unwrap();
            Lacked::of(&out).unwrap()
        };
        let lacked = vec![half(LONGEST / 2), half(n)];
        table.short = Some(Arc::new(Short::new(1, lacked).unwrap()));
        Included::of(&table, &[1, 2]).is_some()
    };
    assert_eq!([LONGEST / 2, LONGEST / 2 + 1].map(of), [true, false]);
}

/// Values of a type an index orders or compares, those at its ends among them.
fn values(kind: TypeKind) -> Vec<Datum> {
    let floats = [
        f64::NEG_INFINITY,
        -1.5,
        -0.0,
        0.0,
        1e-40,
        1.5,
        f64::INFINITY,
        f64::NAN,
        -f64::NAN,
    ];
    let long = |c: &str| Datum::Text(c.repeat(columns::MOST_BYTES + 1).into());
    match kind {
        TypeKind::Bool => [false, true].map(Datum::Bool).into(),
        TypeKind::Int2 => [i16::MIN, -1, 0, 7, i16::MAX].map(Datum::Int2).into(),
        TypeKind::Int4 => [i32::MIN, -1, 0, 7, i32::MAX].map(Datum::Int4).into(),
        TypeKind::Date => [i32::MIN, 0, i32::MAX].map(Datum::Date).into(),
        TypeKind::Int8 => [i64::MIN, -1, 0, 7, i64::MAX].map(Datum::Int8).into(),
        TypeKind::Timestamp => [i64::MIN, 0, i64::MAX].map(Datum::Timestamp).into(),
        TypeKind::TimestampTz => [i64::MIN, 0, i64::MAX].map(Datum::TimestampTz).into(),
        TypeKind::Float4 => floats.map(|x| Datum::Float4(x as f32)).into(),
        TypeKind::Float8 => floats.map(Datum::Float8).into(),
        TypeKind::Uuid => [[0; 16], [255; 16]].map(Datum::Uuid).into(),
        _ => {
            let short = ["", "a", "a "].map(|s| Datum::Text(s.into()));
            let longest = Datum::Text("x".repeat(columns::MOST_BYTES).into());
            let long = [longest, long("x"), long("y")];
            short.into_iter().chain(long).collect()
        }
    }
}

/// What a scan tests of a row is what the index is asked, but for a text that it does not have.
#[test]
fn a_condition_holds_in_the_index_where_it_does_for_the_row() {
    let ops = [
        BinaryOp::Eq,
        BinaryOp::Lt,
        BinaryOp::Le,
        BinaryOp::Gt,
        BinaryOp::Ge,
    ];
    let mut told = 0;
    for kind in [
        TypeKind::Bool,
        TypeKind::Int2,
        TypeKind::Int4,
        TypeKind::Date,
        TypeKind::Int8,
        TypeKind::Timestamp,
        TypeKind::TimestampTz,
        TypeKind::Float4,
        TypeKind::Float8,
        TypeKind::Uuid,
        TypeKind::Text,
        TypeKind::Varchar,
    ] {
        let table = table(&[TypeKind::Int4, kind]);
        let all = Included::of(&table, &[1]).unwrap();
        let compared = all.kinds() == [Kind::Equal];
        let ty = SqlType::of(kind);
        for (value, op) in values(kind).iter().flat_map(|v| ops.map(|op| (v, op))) {
            let test = Test::Is(op, vec![value.clone()]);
            let asked = [Beside { column: 1, test }];
            let (conditions, is_all) = all.conditions(&[1], &asked);
            assert_eq!(is_all, !compared || op == BinaryOp::Eq, "{kind:?} {op:?}");
            assert_eq!(conditions.len(), usize::from(is_all));
            for of in values(kind).into_iter().chain([Datum::Null]) {
                let row = row(&table, &[Datum::Int4(1), of.clone()]);
                let test = Expr::col(0).binary(
                    op,
                    Expr::Literal {
                        value: value.clone(),
                        ty,
                    },
                );
                let holds = eval_row(&test, std::slice::from_ref(&of), &Env::default()).unwrap();
                let unsure = of.bytes().is_some_and(|b| b.len() > columns::MOST_BYTES);
                let want = holds == Datum::Bool(true) || unsure || !is_all;
                assert_eq!(
                    all.may_hold(&row, &conditions),
                    want,
                    "{of:?} {op:?} {value:?}"
                );
                told += usize::from(is_all);
            }
        }
    }
    assert!(told > 500, "{told}");
}

#[test]
fn several_values_nulls_and_what_an_index_cannot_tell() {
    let table = table(&[
        TypeKind::Int4,
        TypeKind::Text,
        TypeKind::Int4,
        TypeKind::Numeric,
    ]);
    // The second column twice.
    let included = [1, 2, 1, 3];
    let all = Included::of(&table, &included).unwrap();
    let of = |column, test| all.conditions(&included, &[Beside { column, test }]);
    let one = |column, test| (vec![Condition { column, test }], true);
    let text = |s: &str| Datum::Text(s.into());
    let is = |values| Test::Is(BinaryOp::Eq, values);
    let among = columns::Test::Among(vec![b"a".to_vec(), b"b".to_vec()]);
    assert_eq!(of(1, is(vec![text("a"), text("b")])), one(0, among));
    let within = |ranges| columns::Test::Within(ranges);
    let two = is(vec![Datum::Int4(3), Datum::Int4(9)]);
    assert_eq!(of(2, two), one(1, within(vec![(3, 3), (9, 9)])));
    // Null is equal to nothing, and nothing is below the least.
    assert_eq!(of(2, is(Vec::new())), one(1, within(Vec::new())));
    let below = Test::Is(BinaryOp::Lt, vec![Datum::Int4(5)]);
    assert_eq!(of(2, below), one(1, within(vec![(i64::MIN, 4)])));
    assert_eq!(of(3, Test::IsNull), one(3, columns::Test::IsNull));
    assert_eq!(of(3, Test::IsNotNull), one(3, columns::Test::NotNull));
    let many = |n| is(vec![Datum::Int4(1); n]);
    assert!(of(2, many(MOST_VALUES)).1);
    for (column, test) in [
        (0, Test::IsNull),
        (2, many(MOST_VALUES + 1)),
        (2, is(vec![Datum::Int8(1)])),
        (3, is(vec![Datum::Int4(1)])),
        (2, Test::Is(BinaryOp::Ne, vec![Datum::Int4(1)])),
    ] {
        assert_eq!(of(column, test.clone()), (Vec::new(), false), "{test:?}");
    }
    // Nobody can tell of a row that cannot be read.
    let (never, _) = of(2, is(Vec::new()));
    let row = row(
        &table,
        &[Datum::Int4(1), text("a"), Datum::Int4(2), Datum::Null],
    );
    assert!(!all.may_hold(&row, &never));
    for (column, is_null) in [(1, false), (2, false), (3, true)] {
        let holds = |test| all.may_hold(&row, &of(column, test).0);
        let of_null = [Test::IsNull, Test::IsNotNull].map(holds);
        assert_eq!(of_null, [is_null, !is_null], "{column}");
    }
    assert!(all.may_hold(&row[..8], &never));
}

#[test]
fn what_conditions_take_is_known() {
    let table = table(&[TypeKind::Int4, TypeKind::Text]);
    let included = Included::of(&table, &[0, 1]).unwrap();
    let text = |n: usize| Datum::Text("x".repeat(n).into());
    let beside = |column, values| {
        let test = Test::Is(BinaryOp::Eq, values);
        vec![Beside { column, test }]
    };
    // No stored text that the index has is longer.
    let most = columns::MOST_BYTES;
    let long = beside(1, vec![text(most), text(most + 1), text(100_000)]);
    let (conditions, all) = included.conditions(&[0, 1], &long);
    let columns::Test::Among(values) = &conditions[0].test else {
        panic!("{conditions:?}");
    };
    assert!(all && values.len() == 1 && values[0].len() == most);
    for values in [vec![text(700); 1000], vec![Datum::Int4(7); 1000]] {
        let column = usize::from(matches!(values[0], Datum::Text(_)));
        let beside = beside(column, values);
        let (conditions, _) = included.conditions(&[0, 1], &beside);
        let size = conditions[0].size();
        assert!(
            (16_000 + column * 700_000..=weight(&beside)).contains(&size),
            "{size}"
        );
    }
    // So many are not compared, and take nothing.
    let many = beside(0, vec![Datum::Int4(7); MOST_VALUES + 1]);
    assert_eq!(weight(&many), 0);
}
