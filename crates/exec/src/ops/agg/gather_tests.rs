//! The rows of an aggregate, kept, ordered and finished.

use super::*;
use crate::expr::Ordered;

/// A delimiter that is one for the first rows and a column for others.
#[test]
fn a_delimiter_may_become_a_column() {
    let texts = |t: &[&str]| {
        let t: Vec<Datum> = t.iter().map(|t| Datum::Text((*t).into())).collect();
        Column::from_datums(SqlType::TEXT, &t).unwrap()
    };
    let mut a = AggExpr::new(AggFunc::StringAgg, Some(Expr::Column(0)));
    a.second = Some(Expr::Column(1));
    let mut all = Gathered::new(&a, &inputs(&a), &[SqlType::TEXT; 2]).unwrap();
    let free = &mut |_| Ok(());
    let comma = Val::Const(Datum::Text(",".into()), SqlType::TEXT);
    assert!(all.keeps_once(1, &comma) && !all.keeps_once(0, &comma));
    let (one, two) = (texts(&["a", "b", "c"]), texts(&["d", "e"]));
    all.add(&[Some(&one), None], &[0, 1, 2], &[0, 1, 0], free)
        .unwrap();
    assert!(!all.keeps_once(1, &Val::Const(Datum::Null, SqlType::TEXT)));
    all.add(
        &[Some(&two), Some(&texts(&["-", "+"]))],
        &[0, 1],
        &[1, 0],
        free,
    )
    .unwrap();
    assert!(!all.keeps_once(1, &comma));
    all.seal(2, free).unwrap();
    let budget = MemoryBudget::new(1 << 20);
    let c = all
        .finish(0, 2, &[], SqlType::TEXT, &Env::default(), &budget)
        .unwrap()
        .unwrap();
    let got: Vec<Datum> = (0..2).map(|i| c.datum(i)).collect();
    assert_eq!(got, ["a,c+e", "b-d"].map(|t| Datum::Text(t.into())));
}

/// What is charged for the rows is what they take.
#[test]
fn what_is_kept_is_charged_to_the_byte() {
    let ids: Vec<Datum> = (0..1000).map(Datum::Int8).collect();
    let ids = Column::from_datums(SqlType::INT8, &ids).unwrap();
    let mut a = AggExpr::new(AggFunc::ArrayAgg, Some(Expr::Column(0)));
    a.order = vec![SortKey::desc(Expr::Column(0))];
    let mut all = Gathered::new(&a, &inputs(&a), &[SqlType::INT8]).unwrap();
    let mut charged = 0;
    let rows: Vec<u32> = (0..1000).collect();
    let gid: Vec<u32> = rows.iter().map(|r| r % 10).collect();
    for n in [100, 100, 1, 999, 1000, 7] {
        all.add(&[Some(&ids)], &rows[..n], &gid, &mut |n| {
            charged += n;
            Ok(())
        })
        .unwrap();
        assert_eq!(charged, all.bytes());
    }
    let n = all.groups.len();
    let mut charged = 0;
    let mut charge = |n| {
        charged += n;
        Ok(())
    };
    all.seal(10, &mut charge).unwrap();
    // The order and where each group starts; and beside them what sorting takes.
    assert_eq!(charged, 4 * (n + 11) + 24 * n);

    // An ordered set finds its order later.
    let mode = AggExpr::ordered(Ordered::Mode, vec![], vec![SortKey::asc(Expr::Column(0))]);
    let mut all = Gathered::new(&mode, &inputs(&mode), &[SqlType::INT8]).unwrap();
    all.add(&[Some(&ids)], &rows, &gid, &mut |_| Ok(()))
        .unwrap();
    let mut charged = 0;
    let mut charge = |n| {
        charged += n;
        Ok(())
    };
    all.seal(10, &mut charge).unwrap();
    assert_eq!(charged, 4 * (1000 + 11));
}

/// A delimiter made a column is charged as one of its length a row.
#[test]
fn a_delimiter_is_charged_when_it_becomes_a_column() {
    let one = vec![Datum::Text("a".into()); 800];
    let one = Column::from_datums(SqlType::TEXT, &one).unwrap();
    let mut a = AggExpr::new(AggFunc::StringAgg, Some(Expr::Column(0)));
    a.second = Some(Expr::Column(1));
    let mut all = Gathered::new(&a, &inputs(&a), &[SqlType::TEXT; 2]).unwrap();
    let long = Val::Const(Datum::Text("-".repeat(100).into()), SqlType::TEXT);
    assert!(all.keeps_once(1, &long));
    let rows: Vec<u32> = (0..800).collect();
    all.add(&[Some(&one), None], &rows, &[0; 800], &mut |_| Ok(()))
        .unwrap();
    let mut charged = Vec::new();
    let mut charge = |n| {
        charged.push(n);
        Ok(())
    };
    all.spread_delimiter(&mut charge).unwrap();
    assert_eq!(charged, [800 * 104 + 100]);
    assert_eq!(all.columns[1].len(), 800);
}
