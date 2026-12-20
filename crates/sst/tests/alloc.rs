//! Zero allocations on the hot paths (AC-33): a counting allocator, per thread.

mod common;

use common::{DB, SST_ID, key, keys};
use pscale_sst::Uncached;
use pscale_sst::block::{Block, BlockBuilder};
use pscale_sst::read::MemObject;
use pscale_sst::ribbon::{self, Filter};
use pscale_sst::source::Memo;
use pscale_sst::zone::NoZones;
use pscale_sst::{EntryRef, Kind, SstWriter, WriterOptions};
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

/// AC-33: the writer allocates per block and per partition, never per entry.
#[test]
fn the_writer_does_not_allocate_per_entry() {
    let sink = Vec::with_capacity(64 * 1024 * 1024);
    let opts = WriterOptions {
        codec: pscale_sst::codec::Codec::None,
        ..WriterOptions::default()
    };
    let mut w = SstWriter::new(sink, opts, NoZones, SST_ID, keys()).unwrap();
    let value = [9u8; 180];
    let mut key = Vec::with_capacity(32);
    let n = 200_000u32;
    let before = allocs();
    for i in 0..n {
        key.clear();
        key.extend_from_slice(&DB.to_be_bytes());
        key.extend_from_slice(b"t0001/");
        key.extend_from_slice(&i.to_be_bytes());
        w.add(EntryRef {
            key: &key,
            ts: 5,
            kind: Kind::Put,
            value: &value,
        })
        .unwrap();
    }
    let during = allocs() - before;
    let (m, _) = w.finish().unwrap();
    // Blocks are cut near 32 KiB; uncompressed, the data bytes count them.
    let blocks = m.data_bytes / (32 * 1024) + 1;
    assert!(
        during <= 4 * blocks,
        "{during} allocations for {n} entries in about {blocks} blocks"
    );
}

/// AC-33: a warm point read (every section already decoded, as on a managed-page hit) allocates
/// a small constant, whatever a partition holds: the page lists of two rounds and the value.
#[test]
fn a_point_read_allocates_a_small_constant() {
    let opts = WriterOptions {
        codec: pscale_sst::codec::Codec::None,
        ..WriterOptions::default()
    };
    let mut w = SstWriter::new(Vec::new(), opts, NoZones, SST_ID, keys()).unwrap();
    let probes: Vec<Vec<u8>> = (0..50_000u32)
        .map(|i| key(DB, format!("t0001/{i:010}").as_bytes()))
        .collect();
    for k in &probes {
        w.add(EntryRef {
            key: k,
            ts: 5,
            kind: Kind::Put,
            value: &[1; 150],
        })
        .unwrap();
    }
    let (meta, bytes) = w.finish().unwrap();
    let obj = Memo::new(Uncached(MemObject(bytes::Bytes::from(bytes))));
    let sst = pscale_sst::Sst::new(&meta, keys());
    for k in &probes {
        pollster::block_on(sst.get(&obj, k, 9)).unwrap();
    }
    let mut most = 0;
    for k in probes.iter().step_by(997) {
        let before = allocs();
        let got = pollster::block_on(sst.get(&obj, k, 9)).unwrap();
        most = most.max(allocs() - before);
        assert!(matches!(got, pscale_sst::Lookup::Found { .. }));
    }
    assert!(most <= 4, "{most} allocations in one point read");
}
