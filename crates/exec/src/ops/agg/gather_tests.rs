//! The rows of an aggregate, kept, ordered and finished.

use super::*;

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
