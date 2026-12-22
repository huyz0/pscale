//! A column's byte accounting against the heap it really takes, counted
//! by a global allocator (AC-69): `gather_bytes` is what `gather`
//! allocates, `heap_bytes` what a gathered column holds, and what
//! `reserve_for` charges is exactly what it and the `extend_from` after
//! it take, bitmap included.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use pscale_exec::batch::Sel;
use pscale_exec::testgen::{Rng, random_batch};

/// Counts live heap bytes and every byte allocated.
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static TAKEN: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// Set while this thread measures: the harness's own threads allocate
    /// too, and their bytes are not the column's.
    static COUNTING: Cell<bool> = const { Cell::new(false) };
}

fn counting() -> bool {
    COUNTING.with(Cell::get)
}

// SAFETY: every call forwards to `System` with the caller's layout; the
// counters only observe.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if counting() {
            LIVE.fetch_add(l.size(), Ordering::Relaxed);
            TAKEN.fetch_add(l.size(), Ordering::Relaxed);
        }
        // SAFETY: the caller's contract, passed on.
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if counting() {
            LIVE.fetch_sub(l.size(), Ordering::Relaxed);
        }
        // SAFETY: the caller's contract, passed on.
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        if counting() {
            LIVE.fetch_add(new, Ordering::Relaxed);
            LIVE.fetch_sub(l.size(), Ordering::Relaxed);
            TAKEN.fetch_add(new.saturating_sub(l.size()), Ordering::Relaxed);
        }
        // SAFETY: the caller's contract, passed on.
        unsafe { System.realloc(p, l, new) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// The counters are process-wide: one test measures at a time, and only
/// its own thread counts.
static SERIAL: Mutex<()> = Mutex::new(());

/// `(live, taken)` change over `f`.
fn measure<T>(f: impl FnOnce() -> T) -> (T, isize, usize) {
    let (live, taken) = (LIVE.load(Ordering::Relaxed), TAKEN.load(Ordering::Relaxed));
    COUNTING.with(|c| c.set(true));
    let out = f();
    COUNTING.with(|c| c.set(false));
    let live = LIVE.load(Ordering::Relaxed) as isize - live as isize;
    (out, live, TAKEN.load(Ordering::Relaxed) - taken)
}

fn selection(rng: &mut Rng, n: usize) -> Vec<u32> {
    (0..n as u32).filter(|_| !rng.chance(3)).collect()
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
            assert_eq!(charged, live, "{}: charged exactly what it took", src.ty);
        }
    }
}

/// Appending row by row doubles each buffer, the bitmap too: a handful
/// of charges, and never more than twice the bytes the rows need.
#[test]
fn appending_row_by_row_doubles_every_buffer() {
    let mut rng = Rng::new(5);
    let (_, src) = random_batch(&mut rng, 4_096);
    for c in &src.columns {
        let mut d = c.gather(&[]);
        let mut charges = 0;
        for i in 0..c.len() as u32 {
            d.reserve_for(c, Sel::Some(&[i]), |b| {
                charges += usize::from(b > 0);
                Ok(())
            })
            .unwrap();
            d.extend_from(c, Sel::Some(&[i])).unwrap();
        }
        let all: Vec<u32> = (0..c.len() as u32).collect();
        let tight = c.gather(&all).heap_bytes();
        // 4,096 rows: 13 doublings of the values, the bitmap's and the
        // strings' besides.
        assert!(charges <= 40, "{}: {charges} charges", c.ty);
        assert!(
            d.heap_bytes() <= 2 * tight + 64,
            "{}: {} for {tight}",
            c.ty,
            d.heap_bytes()
        );
    }
}
