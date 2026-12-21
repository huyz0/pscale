//! A column's byte accounting against the heap it really takes, counted
//! by a global allocator (AC-69): `gather_bytes` is what `gather`
//! allocates, `heap_bytes` what a gathered column holds, and what
//! `reserve_for` charges covers what it and the `extend_from` after it
//! take, within its bitmap estimate.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use pscale_exec::batch::{Column, Sel};
use pscale_exec::testgen::{Rng, random_batch};

/// Counts live heap bytes and every byte allocated.
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static TAKEN: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call forwards to `System` with the caller's layout; the
// counters only observe.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        LIVE.fetch_add(l.size(), Ordering::Relaxed);
        TAKEN.fetch_add(l.size(), Ordering::Relaxed);
        // SAFETY: the caller's contract, passed on.
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Ordering::Relaxed);
        // SAFETY: the caller's contract, passed on.
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        LIVE.fetch_add(new, Ordering::Relaxed);
        LIVE.fetch_sub(l.size(), Ordering::Relaxed);
        TAKEN.fetch_add(new.saturating_sub(l.size()), Ordering::Relaxed);
        // SAFETY: the caller's contract, passed on.
        unsafe { System.realloc(p, l, new) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// The counters are process-wide: one test measures at a time.
static SERIAL: Mutex<()> = Mutex::new(());

/// `(live, taken)` change over `f`.
fn measure<T>(f: impl FnOnce() -> T) -> (T, isize, usize) {
    let (live, taken) = (LIVE.load(Ordering::Relaxed), TAKEN.load(Ordering::Relaxed));
    let out = f();
    let live = LIVE.load(Ordering::Relaxed) as isize - live as isize;
    (out, live, TAKEN.load(Ordering::Relaxed) - taken)
}

fn selection(rng: &mut Rng, n: usize) -> Vec<u32> {
    (0..n as u32).filter(|_| !rng.chance(3)).collect()
}

fn nulls(c: &Column, sel: &[u32]) -> bool {
    sel.iter().any(|&i| !c.is_valid(i as usize))
}

#[test]
fn a_gather_takes_and_holds_what_its_column_says() {
    let _one = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut rng = Rng::new(7);
    for n in [1, 63, 64, 65, 300, 2_000] {
        let (_, batch) = random_batch(&mut rng, n);
        for col in &batch.columns {
            let sel = selection(&mut rng, n);
            let want = col.gather_bytes(&sel);
            let (g, live, taken) = measure(|| col.gather(&sel));
            assert_eq!(taken, want, "{}: gather of {}", col.ty, sel.len());
            assert_eq!(live, g.heap_bytes() as isize, "{}: held", col.ty);
        }
    }
}

#[test]
fn reserve_for_charges_what_the_append_takes() {
    let _one = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut rng = Rng::new(11);
    for (n, m) in [(1, 1), (64, 64), (100, 900), (700, 3), (2_000, 2_000)] {
        let (_, a) = random_batch(&mut rng, n);
        let (_, b) = random_batch(&mut rng, m);
        for (dst, src) in a.columns.iter().zip(&b.columns) {
            // Full columns, no spare room, with or without nulls.
            let keep: Vec<u32> = if rng.chance(2) {
                (0..n as u32)
                    .filter(|&i| dst.is_valid(i as usize))
                    .collect()
            } else {
                (0..n as u32).collect()
            };
            let mut d = dst.gather(&keep);
            let sel = selection(&mut rng, m);
            let mut charged = 0;
            let (r, live, _) = measure(|| {
                d.reserve_for(src, Sel::Some(&sel), |b| {
                    charged = b;
                    Ok(())
                })?;
                d.extend_from(src, Sel::Some(&sel))
            });
            r.unwrap();
            let live = live as usize;
            let ty = src.ty;
            assert!(charged >= live, "{ty}: charged {charged}, took {live}");
            let all = |c: &Column| (0..c.len() as u32).collect::<Vec<_>>();
            // A bitmap exists once either side has a null anywhere.
            if !nulls(&d, &all(&d)) && !nulls(src, &all(src)) {
                assert_eq!(charged, live, "{ty}: no nulls, so exactly");
            } else {
                // The bitmap is estimated: twice its words, plus one.
                let words = (keep.len() + sel.len()).div_ceil(64) + 1;
                assert!(
                    charged <= live + 2 * words * 8 + 8,
                    "{ty}: charged {charged}, took {live}"
                );
            }
        }
    }
}
