//! The slots filled in steps against those one thread fills.

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use super::*;
use crate::memory::MemoryBudget;
use crate::ops::crew::tests::{Cores, One, shared};
use crate::scalar::eval::Env;
use crate::testgen::source::MemSource;
use crate::testgen::{Rng, value};
use crate::types::{Datum, SqlType, TypeKind};

fn check(keys: &[Column], rows: usize, mask: u64, chunk: usize) {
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
    let build = || Build {
        keys: keys.to_vec(),
        rows,
        ..Build::default()
    };
    let slots = (2 * rows).next_power_of_two().max(16);
    let (mut want, mut got) = (build(), build());
    want.slot(slots, mask);
    let shared = shared(Arc::new(One::default()), &Arc::default());
    let how = (slots, mask, chunk);
    got.slot_helped(how, &shared, &mut Watch::default(), &cx)
        .unwrap();
    assert_eq!(got.keys.len(), keys.len());
    let all = |b: &Build| (b.starts.clone(), b.order.clone(), b.hashes.clone());
    assert!(all(&got) == all(&want), "{rows} {mask} {chunk}");
}

#[test]
fn slots_filled_in_steps_are_those_of_one_thread() {
    let mut rng = Rng::new(21);
    for round in 0..60 {
        let rows = [1, 63, 64, 1_000, 5_000][round % 5] + rng.below(9) as usize;
        let some = 1 + rng.below(2 * rows as u64);
        let mut column = |kind: TypeKind, of: &mut dyn FnMut(&mut Rng) -> Datum| {
            let all: Vec<Datum> = (0..rows).map(|_| of(&mut rng)).collect();
            Column::from_datums(SqlType::of(kind), &all).unwrap()
        };
        let number = column(TypeKind::Int8, &mut |r| Datum::Int8(r.below(some) as i64));
        let text = column(TypeKind::Text, &mut |r| value(r, TypeKind::Text));
        // Hashes of two bits, and of the high ones only: a slot for all.
        for mask in [u64::MAX, 3, u64::MAX << 40] {
            for chunk in [16, 700] {
                check(std::slice::from_ref(&number), rows, mask, chunk);
                check(&[text.clone(), number.clone()], rows, mask, chunk);
            }
        }
    }
}

#[test]
fn slots_are_cut_into_parts_of_about_a_chunk() {
    let parts = |rows, slots| Cut::new(rows, slots, u64::MAX, CHUNK).parts();
    assert_eq!(parts(LEAST, 131_072), 4);
    assert_eq!(parts(1_000_000, 2_097_152), 64);
    assert_eq!(parts(100_000_000, 268_435_456), 256);
    // No more parts than slots.
    assert_eq!(Cut::new(40, 16, u64::MAX, 1).parts(), 16);
}

#[test]
fn steps_are_wanted_for_helpers_or_many_rows() {
    let crew = |n| Arc::new(Cores(AtomicUsize::new(n)));
    let helped = Helpers::new(crew(1), 3);
    for (rows, others, any) in [
        (65_535, false, false),
        (65_536, true, false),
        (131_071, true, false),
        (131_072, true, true),
    ] {
        assert_eq!(wanted(rows, &helped), others, "{rows}");
        // No core is idle, or no helper allowed.
        assert_eq!(wanted(rows, &Helpers::new(crew(0), 3)), any, "{rows}");
        assert_eq!(wanted(rows, &Helpers::new(crew(1), 0)), any, "{rows}");
    }
    assert_eq!(BYTES_PER_ROW, 12);
}
