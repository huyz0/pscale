//! `DISTINCT ON`: the first row of each stretch.

use super::ops::{run, show, table};
use crate::error::SqlState;
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::plan::{PhysicalPlan, TableRef};
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

/// `rows` of a number, a text and their place, and the scan of them.
fn rows_of(rows: &[Vec<Datum>]) -> (MemSource, PhysicalPlan) {
    let mut src = MemSource::new();
    let t: TableRef = table(vec![
        Field::new("k", SqlType::INT4, true),
        Field::new("s", SqlType::TEXT, true),
        Field::new("i", SqlType::INT8, false),
    ]);
    src.insert(&t, rows).unwrap();
    let scan = PhysicalPlan::SeqScan {
        table: t,
        projection: vec![0, 1, 2],
        filter: None,
    };
    (src, scan)
}

fn first(input: PhysicalPlan, on: &[usize]) -> PhysicalPlan {
    PhysicalPlan::First {
        input: Box::new(input),
        on: on.to_vec(),
    }
}

/// Stretches longer than a batch, shorter than one and of nulls, over one column and over two.
#[test]
fn a_stretch_goes_on_over_batches_and_nulls_are_equal() {
    let key = |i: i64| match i {
        0..5_000 => Datum::Int4(i as i32 / 1_500),
        5_000..7_000 => Datum::Int4(i as i32 / 3),
        _ => Datum::Null,
    };
    let text = |i: i64| match i / 700 % 3 {
        0 => Datum::Null,
        n => Datum::Text(format!("s{n}").into()),
    };
    let rows: Vec<_> = (0..12_000)
        .map(|i| vec![key(i), text(i), Datum::Int8(i)])
        .collect();
    let (src, scan) = rows_of(&rows);
    let budget = MemoryBudget::new(1 << 24);
    // Those that a filter leaves have gaps, and whole batches without a row.
    let kept = |r: &Vec<Datum>| matches!(r[2], Datum::Int8(i) if i % 7 != 0 && !(2_000..6_500).contains(&i));
    let place = || Expr::col(2);
    let int = |n| Expr::lit(Datum::Int8(n));
    let filtered = PhysicalPlan::Filter {
        input: Box::new(scan.clone()),
        predicate: Expr::And(vec![
            (place().binary(BinaryOp::Mod, int(7))).binary(BinaryOp::Ne, int(0)),
            Expr::Or(vec![
                place().binary(BinaryOp::Lt, int(2_000)),
                place().binary(BinaryOp::Ge, int(6_500)),
            ]),
        ]),
    };
    let some: Vec<_> = rows.iter().filter(|r| kept(r)).cloned().collect();
    for on in [&[0][..], &[1], &[0, 1], &[1, 0]] {
        for (input, rows) in [(&scan, &rows), (&filtered, &some)] {
            let mut want = rows.clone();
            want.dedup_by(|b, a| {
                on.iter()
                    .all(|&c| show(&[vec![a[c].clone()]]) == show(&[vec![b[c].clone()]]))
            });
            let got = run(&first(input.clone(), on), &src, &budget).unwrap();
            assert_eq!(show(&got), show(&want), "on {on:?}");
        }
    }
    assert_eq!(budget.used(), 0);
}

/// The one key kept between batches is paid for.
#[test]
fn the_key_kept_is_charged() {
    let long = Datum::Text("x".repeat(100_000).into());
    let (src, scan) = rows_of(&[vec![Datum::Null, long, Datum::Int8(0)]]);
    let got = run(&first(scan.clone(), &[1]), &src, &MemoryBudget::new(50_000));
    assert_eq!(got.unwrap_err().state, SqlState::OutOfMemory);
    let got = run(&first(scan, &[0]), &src, &MemoryBudget::new(50_000));
    assert_eq!(got.unwrap().len(), 1);
}

#[test]
fn it_is_of_columns_of_its_input() {
    let (_, scan) = rows_of(&[]);
    assert_eq!(first(scan.clone(), &[2]).schema().unwrap().len(), 3);
    assert!(first(scan, &[3]).schema().is_err());
}
