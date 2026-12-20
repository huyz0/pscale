use pscale_blob::ObjectKey;

use super::*;

const BLOCK: usize = 1024;
const OBJECT: &str = "c/sst/1";
/// What one block costs the pool: its bytes, its key and the fixed overhead.
const CHARGE: usize = BLOCK + OBJECT.len() + ENTRY_OVERHEAD;

fn key(i: u64) -> BlockKey {
    BlockKey::new(
        ObjectKey::new(OBJECT).unwrap(),
        i * BLOCK as u64,
        BLOCK as u32,
    )
}

fn put(ram: &Ram, i: u64, class: CacheClass) {
    let k = key(i);
    let h = k.hash64();
    ram.insert(k, h, Bytes::from(vec![i as u8; BLOCK]), class);
}

fn hit(ram: &Ram, i: u64) -> bool {
    let k = key(i);
    let h = k.hash64();
    ram.get(&k, h).is_some()
}

/// Room for 100 data blocks and 20 metadata blocks, one shard.
fn ram() -> Ram {
    Ram::new(100 * CHARGE, 20 * CHARGE, 1)
}

#[test]
fn hits_return_the_bytes_and_capacity_is_never_exceeded() {
    let ram = ram();
    for i in 0..1000 {
        put(&ram, i, CacheClass::Data);
        let (data, meta) = ram.bytes();
        assert!(data <= 100 * CHARGE && meta == 0);
    }
    let k = key(999);
    assert_eq!(ram.get(&k, k.hash64()).unwrap()[0], (999 % 256) as u8);
    assert!(!hit(&ram, 0));
}

#[test]
fn a_scan_never_enters_ram() {
    let ram = ram();
    for i in 0..50 {
        put(&ram, i, CacheClass::Data);
        assert!(hit(&ram, i));
    }
    for i in 1000..2000 {
        put(&ram, i, CacheClass::Scan);
    }
    assert!((0..50).all(|i| hit(&ram, i)));
    assert!(!hit(&ram, 1500));
}

#[test]
fn a_data_flood_never_evicts_metadata() {
    let ram = ram();
    for i in 0..20 {
        put(&ram, 10_000 + i, CacheClass::Meta);
    }
    for i in 0..5000 {
        put(&ram, i, CacheClass::Data);
    }
    assert!((0..20).all(|i| hit(&ram, 10_000 + i)));
    // Metadata beyond its own pool evicts metadata only, by CLOCK: an entry read on every lap
    // stays, the unread ones go.
    for i in 20..60 {
        put(&ram, 10_000 + i, CacheClass::Meta);
        assert!(
            hit(&ram, 10_000),
            "the entry read every lap was evicted at {i}"
        );
    }
    assert!(!hit(&ram, 10_001));
    assert_eq!(ram.bytes().1, 20 * CHARGE);
}

#[test]
fn a_hot_set_survives_a_one_pass_stream_ten_times_ram() {
    let ram = ram();
    let hot = 0..60u64;
    for i in hot.clone() {
        put(&ram, i, CacheClass::Data);
    }
    let (mut hits, mut reads) = (0, 0);
    for round in 0..1000u64 {
        // One new block of the stream, then one read of the hot set.
        put(&ram, 100_000 + round, CacheClass::Data);
        let i = round % 60;
        reads += 1;
        if hit(&ram, i) {
            hits += 1;
        } else {
            put(&ram, i, CacheClass::Data);
        }
    }
    assert!(hits * 100 >= reads * 90, "{hits}/{reads} hot hits");
}

#[test]
fn a_ghost_hit_goes_straight_to_main() {
    let ram = ram();
    put(&ram, 1, CacheClass::Data);
    // Push block 1 out of the small queue unread: it becomes a ghost.
    for i in 100..200 {
        put(&ram, i, CacheClass::Data);
    }
    assert!(!hit(&ram, 1));
    put(&ram, 1, CacheClass::Data);
    // Another 100 one-hit blocks pass through small; block 1 is in main and stays.
    for i in 200..300 {
        put(&ram, i, CacheClass::Data);
    }
    assert!(hit(&ram, 1));
}

#[test]
fn oversized_blocks_and_duplicates_are_not_admitted() {
    let ram = Ram::new(4 * CHARGE, 0, 1);
    let k = key(1);
    ram.insert(
        k.clone(),
        k.hash64(),
        Bytes::from(vec![0; 10 * BLOCK]),
        CacheClass::Data,
    );
    assert_eq!(ram.bytes(), (0, 0));
    put(&ram, 2, CacheClass::Data);
    put(&ram, 2, CacheClass::Data);
    assert_eq!(ram.bytes().0, CHARGE);
    put(&ram, 3, CacheClass::Meta);
    assert_eq!(ram.bytes().1, 0, "no metadata pool, no metadata");
    let k = key(2);
    assert!(ram.contains(&k, k.hash64()));
}

#[test]
fn shards_split_the_capacity() {
    let ram = Ram::new(16 * 100 * CHARGE, 0, 16);
    for i in 0..10_000 {
        put(&ram, i, CacheClass::Data);
    }
    assert!(ram.bytes().0 <= 16 * 100 * CHARGE);
    assert!(ram.bytes().0 >= 12 * 100 * CHARGE, "every shard is used");
}

fn put_owned(ram: &Ram, i: u64, class: CacheClass, db: u64) -> bool {
    let k = key(i);
    let h = k.hash64();
    ram.insert_owned(k, h, Bytes::from(vec![1u8; BLOCK]), class, db, || true)
}

/// What one decoded block costs: a whole page, its key and the overhead.
const PAGE_CHARGE: usize = crate::PAGE + OBJECT.len() + ENTRY_OVERHEAD;

#[test]
fn unlink_removes_one_databases_entries_from_every_queue_and_eviction_skips_their_ids() {
    let ram = Ram::new(40 * PAGE_CHARGE, 10 * PAGE_CHARGE, 1);
    for i in 0..30 {
        assert!(put_owned(&ram, i, CacheClass::Data, i % 2));
    }
    for i in 0..10 {
        // A second read moves some of them to main.
        hit(&ram, i);
    }
    for i in 100..105 {
        assert!(put_owned(&ram, i, CacheClass::Meta, 1));
    }
    assert_eq!(ram.bytes(), (30 * PAGE_CHARGE, 5 * PAGE_CHARGE));
    let out = ram.unlink(1);
    assert_eq!(out.entries, 15 + 5);
    assert_eq!(out.bytes, 20 * BLOCK as u64);
    assert_eq!(out.bodies.len(), 20);
    assert_eq!(ram.bytes(), (15 * PAGE_CHARGE, 0));
    assert!((0..30).all(|i| hit(&ram, i) == (i % 2 == 0)));
    // Fill past capacity: eviction meets the emptied ids, frees them, and the pools stay in
    // bounds with every id used once.
    for i in 200..400 {
        put(&ram, i, CacheClass::Data);
        put_owned(&ram, i + 1000, CacheClass::Meta, 3);
        let (d, m) = ram.bytes();
        assert!(d <= 40 * PAGE_CHARGE && m <= 10 * PAGE_CHARGE);
    }
    assert_eq!(ram.unlink(1).entries, 0);
}

#[test]
fn an_owned_insert_the_check_refuses_is_not_kept() {
    let ram = ram();
    let k = key(1);
    let h = k.hash64();
    assert!(
        !ram.insert_owned(k, h, Bytes::from_static(b"x"), CacheClass::Data, 1, || {
            false
        })
    );
    assert!(!hit(&ram, 1));
}
