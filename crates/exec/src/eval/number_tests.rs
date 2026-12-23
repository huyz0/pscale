//! Casts of a whole column between numbers, booleans and text against the same casts of one value.

use super::{Val, eval};
use crate::batch::{Batch, Column, Sel};
use crate::expr::Expr;
use crate::scalar::eval::{Env, eval_row};
use crate::testgen::{Rng, value};
use crate::types::{Datum, Numeric, SqlType, TypeKind};

const KINDS: [TypeKind; 9] = [
    TypeKind::Bool,
    TypeKind::Int2,
    TypeKind::Int4,
    TypeKind::Int8,
    TypeKind::Float4,
    TypeKind::Float8,
    TypeKind::Numeric,
    TypeKind::Oid,
    TypeKind::Text,
];

/// Values near the ends of the types, and texts of them and of none.
fn edges(k: TypeKind) -> Vec<Datum> {
    let floats = [
        0.0,
        -0.5,
        1.5,
        2.5,
        32_767.5,
        -32_768.5,
        2_147_483_647.5,
        9.3e18,
        1e-300,
        123_456.789,
        4.62164845e6,
        1e37,
        1e39,
        f64::NAN,
        f64::INFINITY,
    ];
    let numerics = [
        (0, 0),
        (5, 1),
        (-25, 1),
        (15, 3),
        (327_675, 1),
        (-21_474_836_485, 1),
        (99, 0),
        (i128::from(i64::MAX) * 10 + 5, 1),
        (10i128.pow(38) - 1, 0),
        (-(10i128.pow(38) - 1), 38),
        (10i128.pow(18), 3),
        (1, 40),
    ];
    let texts = [
        "0",
        "-0",
        "-",
        "",
        " 12 ",
        "+7",
        "1_000",
        "0x1F",
        "12a",
        "99999",
        "-32768",
        "32768",
        "2147483648",
        "123456789012345678",
        "1234567890123456789",
        "9223372036854775808",
        ".5",
        "5.",
        ".",
        "1.2.3",
        "-12.50",
        "1e3",
        "NaN",
        "12345678901234567890.12345",
        "t",
        "TRUE",
        "of",
        "o",
        "yes",
        "nope",
        "1.5",
    ];
    match k {
        TypeKind::Float8 => floats.map(Datum::Float8).to_vec(),
        TypeKind::Float4 => floats.map(|x| Datum::Float4(x as f32)).to_vec(),
        TypeKind::Numeric => {
            let n = |(mantissa, scale)| Datum::Numeric(Numeric { mantissa, scale });
            numerics.into_iter().map(n).collect()
        }
        TypeKind::Text => texts.map(|t| Datum::Text(t.into())).to_vec(),
        TypeKind::Int8 => [i64::MIN, i64::MAX, 40_000, -1].map(Datum::Int8).to_vec(),
        _ => Vec::new(),
    }
}

#[test]
fn a_column_is_cast_as_its_values_are() {
    let mut rng = Rng::new(3);
    let env = Env::default();
    let sized = SqlType::numeric(9, 2);
    let (mut fine, mut refused) = (0, 0);
    for from in KINDS {
        let mut values = edges(from);
        values.extend((0..60).map(|_| value(&mut rng, from)));
        for to in KINDS.map(SqlType::of).into_iter().chain([sized]) {
            let e = Expr::Column(0).cast(to);
            let column = |v: &[Datum]| Column::from_datums(SqlType::of(from), v).unwrap();
            if e.ty(&[crate::types::Field::new("", SqlType::of(from), true)])
                .is_err()
            {
                continue;
            }
            let one = |d: &Datum| eval_row(&e, std::slice::from_ref(d), &env);
            let mut good = Vec::new();
            for d in &values {
                // Alone, whatever comes of it.
                let batch = Batch::new(vec![column(std::slice::from_ref(d))], 1);
                let got = eval(&e, &batch, Sel::All(1), &env);
                match (one(d), got) {
                    (Ok(w), Ok(v)) => {
                        let c = v.into_column(1, Sel::All(1), &env).unwrap();
                        assert_eq!(
                            format!("{:?}", c.datum(0)),
                            format!("{w:?}"),
                            "{d:?} to {to}"
                        );
                        good.push(d.clone());
                    }
                    (Err(w), Err(g)) => {
                        assert_eq!((w.state, w.message), (g.state, g.message), "{d:?} to {to}");
                        refused += 1;
                    }
                    (w, g) => panic!("{d:?} to {to}: {w:?} and {g:?}"),
                }
            }
            // Together with nulls and, beside the selection, all the others.
            let mut all = vec![Datum::Null];
            all.extend(values.iter().cloned());
            let is_good = |d: &Datum| d.is_null() || one(d).is_ok();
            let picks: Vec<u32> = (0..all.len() as u32)
                .filter(|i| is_good(&all[*i as usize]))
                .collect();
            for (rows, sel) in [(&all, Sel::Some(&picks[..])), (&good, Sel::All(good.len()))] {
                let batch = Batch::new(vec![column(rows)], rows.len());
                let Val::Col(c) = eval(&e, &batch, sel, &env).unwrap() else {
                    continue;
                };
                sel.for_each(|i| {
                    let want = one(&rows[i]).unwrap();
                    assert_eq!(format!("{:?}", c.datum(i)), format!("{want:?}"), "{to}");
                    fine += 1;
                });
            }
        }
    }
    assert!(fine > 3_000 && refused > 500, "{fine} {refused}");
}
