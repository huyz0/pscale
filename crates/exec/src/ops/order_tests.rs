//! The sort of row numbers against the comparator it stands for.

use super::{Key, Sizes, compare_rows, sort_rows};
use crate::batch::Column;
use crate::expr::Expr;
use crate::plan::SortKey;
use crate::testgen::{Rng, value};
use crate::types::{Datum, Numeric, SqlType, TypeKind};

fn column(rng: &mut Rng, kind: TypeKind, n: usize, nulls: bool) -> Column {
    let values: Vec<Datum> = (0..n)
        .map(|_| match nulls && rng.chance(8) {
            true => Datum::Null,
            false => value(rng, kind),
        })
        .collect();
    Column::from_datums(SqlType::of(kind), &values).unwrap()
}

/// Of every type, one way and the other, alone and before another key: the
/// order is the one a stable sort by the comparator gives.
#[test]
fn rows_sort_as_the_comparator_says() {
    let mut rng = Rng::new(7);
    let kinds = TypeKind::ALL.into_iter().filter(|k| k.array().is_some());
    for kind in kinds.filter(|k| *k != TypeKind::Varchar && k.is_comparable()) {
        for round in 0..24 {
            let n = 200;
            let first = column(&mut rng, kind, n, round % 3 > 0);
            let second = column(&mut rng, TypeKind::Int2, n, true);
            let key = |rng: &mut Rng| SortKey {
                expr: Expr::Column(0),
                descending: rng.chance(2),
                nulls_first: rng.chance(2),
            };
            let (a, b) = (key(&mut rng), key(&mut rng));
            let keys: Vec<Key<'_>> = vec![(&first, &a), (&second, &b)];
            for keys in [&keys[..1], &keys[..]] {
                let mut want: Vec<u32> = (0..n as u32).collect();
                want.sort_by(|&x, &y| compare_rows(keys, x as usize, y as usize));
                let mut got = Vec::new();
                sort_rows(keys, n, &mut got, &mut Vec::new());
                assert_eq!(got, want, "{kind:?} {a:?} {b:?}");
            }
        }
    }
}

/// Strings that differ only behind their eighth byte, or by their length.
#[test]
fn long_strings_sort_by_all_their_bytes() {
    let texts = ["12345678b", "12345678", "12345678a", "1234567", "12345678a"];
    let of = |kind: TypeKind, texts: &[&str]| {
        let values = texts.iter().map(|t| match kind {
            TypeKind::Bytea => Datum::Bytea(t.as_bytes().into()),
            _ => Datum::Text((*t).into()),
        });
        let values: Vec<Datum> = values.collect();
        let c = Column::from_datums(SqlType::of(kind), &values).unwrap();
        let mut order = Vec::new();
        let key = SortKey::asc(Expr::Column(0));
        sort_rows(&[(&c, &key)], texts.len(), &mut order, &mut Vec::new());
        order
    };
    assert_eq!(of(TypeKind::Text, &texts), [3, 1, 2, 4, 0]);
    assert_eq!(of(TypeKind::Bytea, &["a\0\0", "a", "a\0"]), [1, 2, 0]);
}

/// Numerics of few digits, which their keys tell apart, and of many, large and small, which share
/// them: equal ones of other scales stay in the order they came.
#[test]
fn numerics_of_any_size_sort_by_value() {
    let mut rng = Rng::new(11);
    for round in 0..300 {
        let (long, wide) = (round % 3 == 1, round % 3 == 2);
        let values = (0..100).map(|_| {
            let digits = rng.below(match (long, wide) {
                (true, _) => 38,
                _ => 9,
            }) as u32;
            let mantissa = rng.below(1 << 62) as i128 * rng.below(1 << 62) as i128;
            let mantissa = mantissa % 10_i128.pow(digits + 1) / [1, 10_i128.pow(digits)][round % 2];
            let scale = rng.below(if wide { 1000 } else { 8 }) as u16;
            Datum::Numeric(match rng.below(20) {
                0 => Numeric::NAN,
                1 => Numeric::INFINITY,
                2 => Numeric {
                    mantissa: -1,
                    scale: Numeric::SPECIAL,
                },
                3 => Numeric { mantissa: 0, scale },
                x => Numeric {
                    mantissa: if x % 2 == 0 { mantissa } else { -mantissa },
                    scale,
                },
            })
        });
        let values: Vec<Datum> = values.collect();
        let c = Column::from_datums(SqlType::of(TypeKind::Numeric), &values).unwrap();
        for descending in [false, true] {
            let key = SortKey {
                expr: Expr::Column(0),
                descending,
                nulls_first: false,
            };
            let keys: [Key<'_>; 1] = [(&c, &key)];
            let mut want: Vec<u32> = (0..100).collect();
            want.sort_by(|&x, &y| compare_rows(&keys, x as usize, y as usize));
            let mut got = Vec::new();
            sort_rows(&keys, 100, &mut got, &mut Vec::new());
            assert_eq!(got, want, "round {round}: {values:?}");
        }
    }
}

#[test]
fn sizes_are_the_most_digits_on_each_side_of_the_point() {
    let of = |all: &[(i128, u16)]| {
        let v: Vec<Numeric> = all
            .iter()
            .map(|&(mantissa, scale)| Numeric { mantissa, scale })
            .collect();
        Sizes::of(&v, 0..v.len())
    };
    let sizes = |scale, digits| Sizes { scale, digits };
    assert_eq!(of(&[]), sizes(0, None));
    assert_eq!(of(&[(0, 3), (1, Numeric::SPECIAL)]), sizes(3, None));
    assert_eq!(of(&[(99, 2), (-12_345, 2), (7, 1)]), sizes(2, Some(3)));
    assert_eq!(of(&[(5, 4)]), sizes(4, Some(-3)));
    let both = of(&[(5, 4)]).and(of(&[(1_000, 0)]));
    assert_eq!(both, sizes(4, Some(4)));
}
