//! The sort in steps against the one of a single thread.

use super::super::crew::tests::shared;
use super::super::crew::{Crew, Help};
use super::super::order::sort_rows;
use super::*;
use crate::expr::Expr;
use crate::memory::MemoryBudget;
use crate::scalar::eval::Env;
use crate::testgen::source::MemSource;
use crate::testgen::{Rng, value};
use crate::types::{Datum, Numeric, SqlType, TypeKind};

/// Takes a step of whatever it was asked for when a core is looked for.
#[derive(Default)]
struct One(Mutex<Option<Arc<dyn Help>>>);

impl Crew for One {
    fn idle(&self) -> usize {
        if let Some(w) = &*self.0.lock().unwrap() {
            w.help(&mut || false);
        }
        1
    }
    fn call(&self, work: &Arc<dyn Help>, _: usize) {
        *self.0.lock().unwrap() = Some(Arc::clone(work));
    }
    fn dismiss(&self, _: &Arc<dyn Help>) {
        *self.0.lock().unwrap() = None;
    }
}

fn check(columns: Vec<Column>, keys: &[SortKey], len: usize) -> bool {
    let source = MemSource::new();
    let budget = MemoryBudget::new(1 << 30);
    let cx = Context {
        env: Env {
            budget: Some(&budget),
            ..Env::default()
        },
        source: &source,
        interrupt: None,
    };
    let rows = Rows {
        columns,
        keys: keys.into(),
        key_at: (0..keys.len()).collect(),
        len,
        chunk: 64,
    };
    assert!(rows.is_long());
    let mut want = Vec::new();
    sort_rows(&rows.keys(), len, &mut want, &mut Vec::new());
    let shared = shared(Arc::new(One::default()), &Arc::default());
    let (_, got) = sort(rows, &shared, &mut Watch::default(), &cx).unwrap();
    assert!(got.as_ref().is_none_or(|g| *g == want), "{keys:?}");
    got.is_some()
}

/// Of every type, any way round, with and without nulls and a second key.
#[test]
fn ranges_put_together_are_the_whole_sort() {
    let mut rng = Rng::new(11);
    let (mut helped, mut alone) = (0, 0);
    let kinds = TypeKind::ALL.into_iter().filter(|k| k.array().is_some());
    for kind in kinds.filter(|k| *k != TypeKind::Varchar && k.is_comparable()) {
        for round in 0..16 {
            let len = 256 + rng.below(700) as usize;
            let mut column = |kind, nulls: bool| {
                let one = |rng: &mut Rng| match nulls && rng.chance(8) {
                    true => Datum::Null,
                    false => value(rng, kind),
                };
                let all: Vec<Datum> = (0..len).map(|_| one(&mut rng)).collect();
                Column::from_datums(SqlType::of(kind), &all).unwrap()
            };
            let columns = vec![column(kind, round % 3 > 0), column(TypeKind::Int2, true)];
            let mut key = |c| SortKey {
                expr: Expr::Column(c),
                descending: rng.chance(2),
                nulls_first: rng.chance(2),
            };
            let keys = [key(0), key(1)];
            match check(columns, &keys[..1 + round % 2], len) {
                true => helped += 1,
                false => alone += 1,
            }
        }
    }
    assert!(helped > 10 * 16 && alone < helped, "{helped} {alone}");
}

/// Few values, so that some have more rows than a chunk; and one, or none.
#[test]
fn many_rows_of_one_key_stay_together() {
    let keys = [0, 1].map(|c| SortKey::asc(Expr::Column(c)));
    let mut rng = Rng::new(3);
    for values in [1u64, 2, 5, 40] {
        let len = 1_000;
        let mut column = |of: &mut dyn FnMut(&mut Rng) -> Datum| {
            let all: Vec<Datum> = (0..len).map(|_| of(&mut rng)).collect();
            Column::from_datums(SqlType::INT8, &all).unwrap()
        };
        let first = column(&mut |r| Datum::Int8(r.below(values) as i64));
        let second = column(&mut |r| Datum::Int8(r.below(1 << 40) as i64));
        assert!(check(vec![first.clone(), second], &keys, len));
        assert!(check(vec![first], &keys[..1], len));
        let nothing = column(&mut |_| Datum::Null);
        assert!(check(vec![nothing], &keys[..1], len));
    }
}

/// Numerics of one size and scale in a chunk, and of another in the next: the `u64`s of all have
/// one unit.
#[test]
fn numerics_have_one_unit_in_all_chunks() {
    let keys = [SortKey::asc(Expr::Column(0))];
    let mut rng = Rng::new(5);
    let number = |mantissa, scale| Datum::Numeric(Numeric { mantissa, scale });
    // Digits before the point and after it, chunk by chunk.
    for sizes in [
        [(4, 2), (6, 0)],
        [(3, 0), (2, 16)],
        [(9, 9), (9, 10)],
        [(30, 2), (1, 30)],
    ] {
        let all: Vec<Datum> = (0..1_000)
            .map(|i| {
                let (before, after) = sizes[i / 64 % 2];
                let most = 10_i128.pow(before + after);
                let wide =
                    (i128::from(rng.below(u64::MAX)) << 64) | i128::from(rng.below(u64::MAX));
                match rng.below(40) {
                    0 => Datum::Numeric(Numeric::NAN),
                    1 => Datum::Numeric(Numeric::NEG_INFINITY),
                    2 => number(0, after as u16),
                    _ => number(wide % most, after as u16),
                }
            })
            .collect();
        let column = Column::from_datums(SqlType::of(TypeKind::Numeric), &all).unwrap();
        assert!(check(vec![column], &keys, all.len()));
    }
}

#[test]
fn ranges_have_about_as_many_rows_as_chunks() {
    let n = 40 * 1_024u64;
    let chunks: Vec<Vec<Pair>> = (0..40)
        .map(|c| (c..n).step_by(40).map(|k| (k * 7, k as u32)).collect())
        .collect();
    let ends = cuts(&chunks, 1_024);
    assert!((38..=40).contains(&ends.len()), "{}", ends.len());
    let mut last = 0;
    for e in ends {
        let rows = (e - last) / 7;
        assert!((512..2_048).contains(&rows), "{rows}");
        last = e;
    }
    // A key ends one range at most.
    let same = vec![vec![(5, 0); 4_096], vec![(9, 0); 4_096]];
    assert_eq!(cuts(&same, 1_024), [5, 9]);
}
