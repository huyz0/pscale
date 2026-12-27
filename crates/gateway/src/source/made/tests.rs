use pscale_exec::memory::MemoryBudget;
use pscale_exec::row::encode;
use pscale_exec::types::{Datum, Field, SqlType};
use pscale_search::columns::Column;

use super::*;

const KINDS: [TypeKind; 9] = [
    TypeKind::Int4,
    TypeKind::Bool,
    TypeKind::Int2,
    TypeKind::Int8,
    TypeKind::Float4,
    TypeKind::Float8,
    TypeKind::Text,
    TypeKind::Uuid,
    TypeKind::Interval,
];

fn table() -> TableRef {
    let field = |kind: &TypeKind| Field::new("c", SqlType::of(*kind), true);
    TableRef {
        scan: 0,
        heap: 0,
        short: None,
        alias: None,
        id: 7,
        name: "t".into(),
        columns: KINDS.iter().map(field).collect(),
        primary_key: vec![0],
    }
}

/// Row `i`, with a null in one column.
fn row(i: usize) -> Vec<Datum> {
    let n = [i as i64, -(i as i64), i64::MIN, i64::MAX][i % 4];
    let x = [n as f64 / 3.0, -0.0, f64::NAN, -f64::NAN, f64::NEG_INFINITY][i % 5];
    let mut all = vec![
        Datum::Int4(i as i32),
        Datum::Bool(i.is_multiple_of(2)),
        Datum::Int2(n as i16),
        Datum::Int8(n),
        Datum::Float4(x as f32),
        Datum::Float8(x),
        Datum::Text("é".repeat(i % 40).into()),
        Datum::Uuid([i as u8; 16]),
        Datum::Interval(pscale_exec::types::Interval::of_span(n.into())),
    ];
    if (1..9).contains(&(i % 10)) {
        all[i % 10] = Datum::Null;
    }
    all
}

fn encoded(row: &[Datum]) -> Vec<u8> {
    let mut out = Vec::new();
    encode(row, &table().columns, &mut out).unwrap();
    out
}

/// What an index has beside, which is what [`Included::values`] says of the stored rows, gives these again.
#[test]
fn the_rows_are_those_that_the_index_was_made_of() {
    let table = table();
    let beside = [6, 1, 2, 3, 4, 5, 8, 7, 1];
    let included = Arc::new(Included::of(&table, &beside).unwrap());
    let wanted_of = |columns: &[usize]| {
        let flag = |c| columns.contains(&c);
        (0..KINDS.len()).map(flag).collect::<Vec<_>>()
    };
    let budget = MemoryBudget::new(1 << 20);
    for columns in [&[1, 2, 3, 4, 5, 6, 7, 8][..], &[6], &[2, 8], &[]] {
        let wanted = wanted_of(columns);
        let open = || {
            let making = Making::of(&table, (&included, &beside), &wanted).unwrap();
            assert!(!making.reads_keys() && making.columns.len() == columns.len());
            let mut rows = Rows {
                len: 3_000,
                columns: vec![Column::default(); making.columns.len()],
                ..Rows::default()
            };
            for i in 0..rows.len {
                let stored = encoded(&row(i));
                let values = included.values(&stored).unwrap();
                for (to, n) in rows.columns.iter_mut().zip(&making.columns) {
                    to.add(values[*n]);
                }
            }
            Made::new(making, rows, budget.reservation())
        };
        let want: Vec<_> = (0..3_000)
            .map(|i| {
                let of = row(i).into_iter().zip(&wanted);
                let of: Vec<_> = of.map(|(d, w)| if *w { d } else { Datum::Null }).collect();
                encoded(&of)
            })
            .collect();
        for max in [1, 7, 1_024] {
            let mut made = open();
            assert!(made.count() == 3_000 && made.lends() && made.knows(&table, &wanted));
            let mut got = Vec::new();
            loop {
                let mut some = Vec::new();
                made.rows(max, &mut some).unwrap();
                if some.is_empty() {
                    break;
                }
                got.extend(some.into_iter().map(<[u8]>::to_vec));
            }
            assert!(got == want, "{columns:?} {max}");
            assert_eq!(made.next_row().unwrap(), None);
        }
        assert_eq!(open().next_row().unwrap(), Some(&want[0][..]));
    }
    // The key is in no column beside, and what neither has is not made.
    let making = Making::of(&table, (&included, &beside), &wanted_of(&[0, 1])).unwrap();
    assert!(making.reads_keys());
    assert!(Making::of(&table, (&included, &beside[..2]), &wanted_of(&[2])).is_none());
}

/// A reader that wants more than was said is told so, not given nulls.
#[test]
fn a_column_that_was_not_wanted_is_not_null() {
    let table = table();
    let included = Arc::new(Included::of(&table, &[1]).unwrap());
    let none = [false; KINDS.len()];
    let making = Making::of(&table, (&included, &[1]), &none).unwrap();
    let rows = Rows {
        len: 2,
        ..Rows::default()
    };
    let mut made = Made::new(making, rows, MemoryBudget::new(1).reservation());
    let mut one = none;
    one[1] = true;
    assert!(!made.knows(&table, &one));
    assert!(made.next_row().is_err() && made.rows(5, &mut Vec::new()).is_err());
}
