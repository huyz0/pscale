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

/// Room for 100 blocks, one shard.
fn ram() -> Ram {
    Ram::new(100 * CHARGE, 1)
}

#[test]
fn hits_return_the_bytes_and_capacity_is_never_exceeded() {
    let ram = ram();
    for i in 0..1000 {
        put(&ram, i, CacheClass::Data);
        assert!(ram.bytes() <= 100 * CHARGE);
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

/// Index and filter partitions need no part of their own: many reads ask for each, and few for the blocks below, so
/// they stay, where they are a fifth of what fits and where they are nearly all of it.
#[test]
fn what_finds_blocks_stays_by_itself() {
    for finds in [200, 800] {
        let ram = Ram::new(1_000 * CHARGE, 1);
        let mut rng = pscale_sim::Entropy::new(finds);
        let mut missed = 0;
        for n in 0..60_000 {
            let i = rng.below(finds);
            let block = 1_000_000 + i * 100 + rng.below(100);
            for k in [i, block] {
                if !hit(&ram, k) {
                    put(&ram, k, CacheClass::Data);
                    missed += u32::from(k == i && n >= 30_000);
                }
            }
        }
        assert!(missed < 300, "1 in 100 of {finds}: {missed}");
    }
}

/// Reads of a filter partition, an index partition and a block of tables whose partitions take so many percent of the
/// cache, the low keys more often: misses in hundredths of a read, once they no longer change.
#[test]
fn reads_through_partitions_miss_seldom() {
    const FIT: u64 = 8192;
    for (percent, most) in [(2, 21), (20, 89), (100, 104)] {
        let ram = Ram::new(FIT as usize * CHARGE, 8);
        let mut rng = pscale_sim::Entropy::new(5);
        let parts = FIT * percent / 100;
        let mut missed = 0;
        for n in 0..90_000 {
            let below = rng.below(1 << 30) + 1;
            let at = rng.below(below);
            let part = (at * (parts / 2)) >> 30;
            let block = 1_000_000 + ((at * (parts * 100)) >> 30);
            for k in [part * 2, part * 2 + 1, block] {
                if !hit(&ram, k) {
                    put(&ram, k, CacheClass::Data);
                    missed += u64::from(n >= 60_000);
                }
            }
        }
        let missed = missed / 300;
        assert!(missed <= most, "{percent}%: {missed}");
    }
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
    let ram = Ram::new(4 * CHARGE, 1);
    let k = key(1);
    ram.insert(
        k.clone(),
        k.hash64(),
        Bytes::from(vec![0; 10 * BLOCK]),
        CacheClass::Data,
    );
    assert_eq!(ram.bytes(), 0);
    put(&ram, 2, CacheClass::Data);
    put(&ram, 2, CacheClass::Data);
    assert_eq!(ram.bytes(), CHARGE);
    let k = key(2);
    assert!(ram.contains(&k, k.hash64()));
}

#[test]
fn shards_split_the_capacity() {
    let ram = Ram::new(16 * 100 * CHARGE, 16);
    for i in 0..10_000 {
        put(&ram, i, CacheClass::Data);
    }
    assert!(ram.bytes() <= 16 * 100 * CHARGE);
    assert!(ram.bytes() >= 12 * 100 * CHARGE, "every shard is used");
}

#[test]
fn shards_take_even_shares_and_count_what_they_answer() {
    // Room for twice the entries, so that only an uneven spread evicts any.
    let ram = Ram::new(16 * 200 * CHARGE, 16);
    (0..1_600).for_each(|i| put(&ram, i, CacheClass::Data));
    assert!(ram.shards.iter().all(|s| {
        let s = s.lock().unwrap();
        let held = (s.small_bytes + s.main_bytes) / CHARGE;
        (50..=200).contains(&held)
    }));
    assert_eq!(ram.hits(), 0);
    let found = (0..2_000).filter(|&i| hit(&ram, i)).count();
    assert_eq!((found, ram.hits()), (1_600, 1_600));
}

fn put_owned(ram: &Ram, i: u64, class: CacheClass, db: u64) -> bool {
    let k = key(i);
    let h = k.hash64();
    ram.insert_owned(k, h, Bytes::from(vec![1u8; BLOCK]), class, db, || true)
}

/// What one decoded block costs: a whole page, its key and the overhead.
const PAGE_CHARGE: usize = crate::PAGE + OBJECT.len() + ENTRY_OVERHEAD;

/// Every shard's books balance: each queue's bytes equal its live slots' charges, every id is
/// in exactly one queue or the free list, and queued ids are exactly the live slots.
fn consistent(ram: &Ram) {
    for s in &ram.shards {
        let sh = s.lock().unwrap();
        let sum = |q: &std::collections::VecDeque<u32>, want: Queue| -> usize {
            q.iter()
                .map(|id| {
                    let slot = sh.slots[*id as usize]
                        .as_ref()
                        .expect("a queued id is live");
                    assert_eq!(slot.queue, want, "a slot knows the queue it is in");
                    slot.charge()
                })
                .sum()
        };
        assert_eq!(sum(&sh.small, Queue::Small), sh.small_bytes);
        assert_eq!(sum(&sh.main, Queue::Main), sh.main_bytes);
        let mut seen = vec![0u8; sh.slots.len()];
        for id in sh.small.iter().chain(&sh.main).chain(&sh.free) {
            seen[*id as usize] += 1;
        }
        assert!(seen.iter().all(|n| *n == 1), "every id once: {seen:?}");
        for (slot, owner) in sh.slots.iter().zip(&sh.owners) {
            let want = slot.as_ref().and_then(|s| s.owner).unwrap_or(NO_OWNER);
            assert_eq!(*owner, want, "the dense owners match the slots");
        }
        let live = sh.slots.iter().filter(|s| s.is_some()).count();
        assert_eq!(live, sh.small.len() + sh.main.len());
    }
}

#[test]
fn unlink_removes_one_databases_entries_from_every_queue_and_frees_their_ids() {
    let ram = Ram::new(20 * PAGE_CHARGE, 1);
    for i in 0..20 {
        assert!(put_owned(&ram, i, CacheClass::Data, i % 2));
        hit(&ram, i);
    }
    // Past capacity: small's entries were read, so they move to main.
    for i in 20..30 {
        assert!(put_owned(&ram, i, CacheClass::Data, i % 2));
    }
    {
        let sh = ram.shards[0].lock().unwrap();
        assert!(
            sh.main_bytes > 0 && sh.small_bytes > 0,
            "both data queues hold entries"
        );
    }
    consistent(&ram);
    let resident: Vec<u64> = (0..30).filter(|i| hit(&ram, *i)).collect();
    let ones = resident.iter().filter(|i| *i % 2 == 1).count() as u64;
    let out = ram.unlink(1);
    assert_eq!(out.entries, ones);
    assert_eq!(out.bytes, ones * BLOCK as u64);
    assert_eq!(out.bodies.len() as u64, ones);
    consistent(&ram);
    assert!(resident.iter().all(|i| hit(&ram, *i) == (i % 2 == 0)));
    for i in 200..400 {
        put(&ram, i, CacheClass::Data);
        put_owned(&ram, i + 1000, CacheClass::Data, 3);
        put_owned(&ram, i + 2000, CacheClass::Data, 1);
        if i % 50 == 0 {
            ram.unlink(1);
        }
        consistent(&ram);
        assert!(ram.bytes() <= 20 * PAGE_CHARGE);
    }
}

#[test]
fn an_owned_insert_checks_its_ticket_under_the_shard_lock() {
    let ram = ram();
    let k = key(1);
    let h = k.hash64();
    let held = || {
        matches!(
            ram.shards[0].try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        )
    };
    let mut checked = false;
    assert!(
        ram.insert_owned(k, h, Bytes::from_static(b"x"), CacheClass::Data, 1, || {
            checked = held();
            true
        })
    );
    assert!(
        checked,
        "the check ran while the insert held the shard's lock"
    );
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
