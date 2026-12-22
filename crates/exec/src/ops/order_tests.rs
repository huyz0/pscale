//! The sort of row numbers against the comparator it stands for.

use super::{Key, compare_rows, sort_rows};
use crate::batch::Column;
use crate::expr::Expr;
use crate::plan::SortKey;
use crate::testgen::{Rng, value};
use crate::types::{Datum, SqlType, TypeKind};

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
    let none = [TypeKind::Varchar, TypeKind::Json, TypeKind::Jsonb];
    let kinds = TypeKind::ALL.into_iter().filter(|k| k.array().is_some());
    for kind in kinds.filter(|k| !none.contains(k)) {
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
