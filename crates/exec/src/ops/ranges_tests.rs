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

fn check(columns: Vec<Column>, keys: &[SortKey], len: usize) {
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
    assert!(got == want, "{keys:?}");
}

/// Of every type, any way round, with and without nulls and a second key.
#[test]
fn ranges_put_together_are_the_whole_sort() {
    let mut rng = Rng::new(11);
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
            check(columns, &keys[..1 + round % 2], len);
        }
    }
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
        check(vec![first.clone(), second], &keys, len);
        check(vec![first], &keys[..1], len);
        let nothing = column(&mut |_| Datum::Null);
        check(vec![nothing], &keys[..1], len);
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
        check(vec![column], &keys, all.len());
    }
}

/// However many rows have one key, one step takes few of them: whoever takes it can leave soon.
#[test]
fn ranges_have_about_as_many_rows_as_chunks() {
    let (len, each) = (40 * 1_024usize, 1_024);
    let mut rng = Rng::new(9);
    let column = |all: Vec<i64>| {
        let all: Vec<Datum> = all.into_iter().map(Datum::Int8).collect();
        Column::from_datums(SqlType::INT8, &all).unwrap()
    };
    let second = column((0..len).map(|_| rng.below(1 << 40) as i64).collect());
    let keys = [0, 1].map(|c| SortKey::asc(Expr::Column(c)));
    for values in [1, 3, 1 << 30] {
        let first = column((0..len).map(|_| rng.below(values) as i64).collect());
        let keys: Vec<Key<'_>> = [&first, &second].into_iter().zip(&keys).collect();
        for ties in [&keys[1..], &[]] {
            let chunks = (0..len as u32).collect::<Vec<u32>>();
            let chunks = chunks.chunks(each).map(|c| {
                let mut c: Vec<Pair> = Vec::from_iter(c.iter().map(|&r| {
                    let Datum::Int8(v) = first.datum(r as usize) else {
                        unreachable!("no nulls")
                    };
                    (v as u64, r)
                }));
                c.sort_unstable_by(|&a, &b| compare(ties, a, b));
                c
            });
            let runs = Runs::cut(chunks.collect(), 0, ties, each);
            assert!((38..=40).contains(&runs.len()), "{}", runs.len());
            let sizes = (0..runs.len()).map(|i| runs.merge(i, ties).len());
            let sizes: Vec<usize> = sizes.collect();
            assert_eq!(sizes.iter().sum::<usize>(), len);
            assert!(sizes.iter().all(|n| (256..2_048).contains(n)), "{sizes:?}");
        }
    }
}

/// Nor however many chunks there are, also where all look alike.
#[test]
fn ranges_are_as_short_in_a_very_long_sort() {
    let (chunks, each) = (600, 1_024usize);
    let mut rng = Rng::new(4);
    for kind in 0..3 {
        let all = (0..chunks).map(|c| {
            let mut c = Vec::from_iter((0..each).map(|i| {
                let key = match kind {
                    0 => rng.below(1 << 40),
                    1 => i as u64,
                    _ => (i % 100) as u64,
                };
                (key, (c * each + i) as u32)
            }));
            c.sort_unstable();
            c
        });
        let runs = Runs::cut(all.collect(), 0, &[], each);
        let sizes = (0..runs.len()).map(|i| runs.merge(i, &[]).len());
        let largest = sizes.max().unwrap();
        assert!(largest < 2 * each, "{kind}: {largest}");
    }
}

#[test]
fn a_sort_is_long_from_four_chunks() {
    let rows = |len, keys: &[SortKey]| Rows {
        columns: vec![],
        keys: keys.into(),
        key_at: Arc::new([]),
        len,
        chunk: CHUNK,
    };
    let keys = [SortKey::asc(Expr::Column(0))];
    assert!(rows(65_536, &keys).is_long());
    assert!(!rows(65_535, &keys).is_long());
    assert!(!rows(65_536, &[]).is_long());
    // Three pairs of 16 bytes, and two numbers.
    assert_eq!(BYTES_PER_ROW, 56);
}
