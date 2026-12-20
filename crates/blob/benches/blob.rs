//! The client's own cost per request, over the in-process fake so the network is not measured:
//! budget, meter, hedge bookkeeping, timeout and the transport call. Reports time and
//! allocations per GET (divan's counting allocator).

use std::sync::Arc;

use bytes::Bytes;
use pscale_blob::{
    Blob, BlobSettings, ByteRange, MemStore, ObjectKey, Priority, VirtualTime, block_on,
};

#[global_allocator]
static ALLOC: divan::AllocProfiler = divan::AllocProfiler::system();

fn main() {
    divan::main();
}

fn setup(hedge: bool) -> (VirtualTime, Blob, ObjectKey) {
    let time = VirtualTime::new();
    let store = MemStore::new(Arc::new(time.clone()), 1);
    let key = ObjectKey::new("c1/b1/sst/0001").unwrap();
    store.poke(&key, Bytes::from(vec![7u8; 4 << 20]));
    let mut settings = BlobSettings::default();
    settings.budget.get.peak_per_s = 1e12;
    settings.budget.get.sustained_per_s = 1e12;
    if !hedge {
        settings.hedge = None;
    }
    let blob = Blob::new(Arc::new(store), Arc::new(time.clone()), settings, 1);
    (time, blob, key)
}

/// One ranged 32 KiB GET through the whole client, hedging on (the default).
#[divan::bench]
fn get_32k(bencher: divan::Bencher) {
    let (time, blob, key) = setup(true);
    let range = ByteRange::span(1 << 20, 32 << 10).unwrap();
    bencher.bench_local(|| block_on(&time, blob.get(&key, range, Priority::Foreground)).unwrap());
}

/// The same GET with hedging off: the hedge timer's share of the client's cost.
#[divan::bench]
fn get_32k_no_hedge(bencher: divan::Bencher) {
    let (time, blob, key) = setup(false);
    let range = ByteRange::span(1 << 20, 32 << 10).unwrap();
    bencher.bench_local(|| block_on(&time, blob.get(&key, range, Priority::Foreground)).unwrap());
}
