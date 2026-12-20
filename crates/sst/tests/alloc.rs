//! Zero allocations on the hot paths (AC-33): a counting allocator, per thread.

use pscale_sst::block::{Block, BlockBuilder};
use pscale_sst::ribbon::{self, Filter};
use pscale_sst::{EntryRef, Kind};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

thread_local! {
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
}

// SAFETY: forwards to the system allocator unchanged; only counts calls.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.with(|a| a.set(a.get() + 1));
        // SAFETY: the caller's contract for `alloc` is passed on unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System.alloc` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn allocs() -> u64 {
    ALLOCS.with(Cell::get)
}

/// AC-33: seeking a block, stepping through it and querying a filter allocate nothing once the
/// iterator's key buffer has grown.
#[test]
fn hot_paths_allocate_nothing() {
    let mut b = BlockBuilder::new();
    let mut keys = Vec::new();
    for i in 0..150u32 {
        let k = format!("t0001/{i:010}").into_bytes();
        b.add(&EntryRef {
            key: &k,
            ts: 5,
            kind: Kind::Put,
            value: &[7; 170],
        });
        keys.push(k);
    }
    let bytes = b.finish().to_vec();
    let mut s = ribbon::Scratch::default();
    s.hashes.extend(keys.iter().map(|k| ribbon::key_hash(k)));
    let mut fbytes = Vec::new();
    ribbon::build(&mut s, &mut fbytes);
    let f = Filter::parse(&fbytes).unwrap();
    let mut it = Block::parse(&bytes)
        .unwrap()
        .iter_with(Vec::with_capacity(64));
    let before = allocs();
    let mut hits = 0;
    for k in &keys {
        hits += usize::from(it.seek(k, 9).unwrap());
        hits += usize::from(f.may_contain(ribbon::key_hash(k)));
    }
    let mut it = Block::parse(&bytes)
        .unwrap()
        .iter_with(it.into_key_buffer());
    while it.advance().unwrap() {
        hits += usize::from(!it.entry().value.is_empty());
    }
    assert_eq!(allocs() - before, 0, "allocations on a hot path");
    assert_eq!(hits, 450);
}
