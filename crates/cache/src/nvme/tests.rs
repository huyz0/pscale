use super::*;
use crate::MemDevice;

const REGION: u64 = 64 << 10;

fn settings() -> NvmeSettings {
    NvmeSettings {
        region_bytes: REGION,
        flush_bytes: 8 << 10,
    }
}

fn k(i: u64) -> BlockKey {
    format::key("c/sst/1", i * 4096, 4096)
}

fn body(i: u64) -> Vec<u8> {
    (0..4096u64).map(|j| (i * 31 + j) as u8).collect()
}

fn get(n: &mut Nvme, i: u64) -> Option<Bytes> {
    let key = k(i);
    let hash = key.hash64();
    match n.lookup(hash, &key)? {
        Found::Buffered(body) => Some(body),
        Found::Device {
            at,
            len,
            region,
            off,
        } => {
            let mut buf = Vec::new();
            let out = Nvme::read(&*n.device(), at, len, &key, &mut buf);
            let out = out.map(|body| Bytes::copy_from_slice(&buf[body]));
            if out.is_none() {
                n.corrupt(hash, region, off);
            }
            out
        }
    }
}

fn put(n: &mut Nvme, i: u64) {
    let key = k(i);
    n.insert(&key, key.hash64(), CacheClass::Data, &body(i));
}

#[test]
fn entries_read_back_from_the_buffer_and_the_device() {
    let dev = MemDevice::new(8 * REGION as usize);
    let mut n = Nvme::open(Arc::new(dev.clone()), &settings());
    put(&mut n, 1);
    assert_eq!(
        get(&mut n, 1).as_deref(),
        Some(&body(1)[..]),
        "from the write buffer"
    );
    assert_eq!(dev.writes(), 1, "only the trailer clear so far");
    for i in 2..10 {
        put(&mut n, i);
    }
    assert!(dev.writes() > 1, "the buffer flushed");
    for i in 1..10 {
        assert_eq!(get(&mut n, i).as_deref(), Some(&body(i)[..]), "{i}");
    }
    assert!(get(&mut n, 99).is_none());
    put(&mut n, 1);
    assert_eq!(n.stats.admitted, 9, "a present entry is not written twice");
}

#[test]
fn sealed_regions_survive_a_restart_and_the_open_one_does_not() {
    let dev = MemDevice::new(8 * REGION as usize);
    let mut n = Nvme::open(Arc::new(dev.clone()), &settings());
    // About 15 entries of 4 KiB fill a 64 KiB region; 40 entries seal two regions.
    for i in 0..40 {
        put(&mut n, i);
    }
    drop(n);
    let mut n = Nvme::open(Arc::new(dev.clone()), &settings());
    assert_eq!(n.stats.recovered_regions, 2);
    let back: Vec<u64> = (0..40).filter(|i| get(&mut n, *i).is_some()).collect();
    assert_eq!(
        back,
        (0..30).collect::<Vec<_>>(),
        "two sealed regions of 15 each"
    );
    // A clean seal keeps the open region too.
    for i in 40..45 {
        put(&mut n, i);
    }
    n.seal();
    let mut n = Nvme::open(Arc::new(dev), &settings());
    assert!((40..45).all(|i| get(&mut n, i).is_some()));
    assert_eq!(n.stats.recovered_regions, 3);
}

#[test]
fn the_oldest_region_is_reclaimed_whole_when_the_device_is_full() {
    let dev = MemDevice::new(4 * REGION as usize);
    let mut n = Nvme::open(Arc::new(dev.clone()), &settings());
    for i in 0..200 {
        put(&mut n, i);
    }
    assert!(n.stats.reclaimed > 0);
    assert!(get(&mut n, 0).is_none(), "the first region went first");
    assert!(get(&mut n, 199).is_some());
    let held = (0..200).filter(|i| get(&mut n, *i).is_some()).count() as u64;
    assert!(held * 4096 <= n.capacity(), "{held} entries");
    // Reopening after reclaim: the reused region's old index is gone with its trailer.
    n.seal();
    let mut n = Nvme::open(Arc::new(dev), &settings());
    assert!(get(&mut n, 0).is_none());
    assert!(get(&mut n, 199).is_some());
}

#[test]
fn a_flipped_bit_is_never_served() {
    let dev = MemDevice::new(8 * REGION as usize);
    let mut n = Nvme::open(Arc::new(dev.clone()), &settings());
    for i in 0..20 {
        put(&mut n, i);
    }
    n.seal();
    let Some(Found::Device { at, .. }) = n.lookup(k(3).hash64(), &k(3)) else {
        panic!("on the device")
    };
    dev.flip_bit(at + 100, 3);
    assert!(get(&mut n, 3).is_none());
    assert_eq!(n.stats.corrupt, 1);
    assert!(!n.contains(k(3).hash64()), "dropped from the index");
    assert!(get(&mut n, 4).is_some());
}

#[test]
fn a_torn_trailer_drops_its_region_on_reopen() {
    let dev = MemDevice::new(8 * REGION as usize);
    let mut n = Nvme::open(Arc::new(dev.clone()), &settings());
    for i in 0..20 {
        put(&mut n, i);
    }
    n.seal();
    drop(n);
    // Damage the trailer of the region that holds entry 0.
    let Some(Found::Device { region, .. }) =
        Nvme::open(Arc::new(dev.clone()), &settings()).lookup(k(0).hash64(), &k(0))
    else {
        panic!("sealed")
    };
    let trailer_at = (u64::from(region) + 1) * REGION - TRAILER as u64;
    dev.flip_bit(trailer_at + 20, 1);
    let mut n = Nvme::open(Arc::new(dev), &settings());
    assert_eq!(n.stats.recovered_regions, 1);
    assert!(get(&mut n, 0).is_none());
    assert!(get(&mut n, 19).is_some());
}

#[test]
fn a_write_error_stops_admission_and_reads_go_on() {
    let dev = MemDevice::new(8 * REGION as usize);
    let mut n = Nvme::open(Arc::new(dev.clone()), &settings());
    for i in 0..20 {
        put(&mut n, i);
    }
    dev.fail_writes(true);
    for i in 20..40 {
        put(&mut n, i);
    }
    assert!(n.disabled());
    assert_eq!(n.stats.write_errors, 1);
    assert!(get(&mut n, 0).is_some(), "sealed entries still read");
    assert!(
        (15..40).all(|i| get(&mut n, i).is_none()),
        "the failed region is forgotten"
    );
    dev.fail_writes(false);
    put(&mut n, 50);
    assert!(get(&mut n, 50).is_none(), "admission stays off");
}

#[test]
fn oversized_entries_and_tiny_devices_are_refused() {
    let mut n = Nvme::open(Arc::new(MemDevice::new(8 * REGION as usize)), &settings());
    let key = format::key("c/big", 0, u32::MAX);
    n.insert(
        &key,
        key.hash64(),
        CacheClass::Data,
        &vec![0; REGION as usize],
    );
    assert_eq!(n.stats.too_large, 1);
    let mut n = Nvme::open(Arc::new(MemDevice::new(REGION as usize)), &settings());
    assert!(n.disabled(), "one region cannot rotate");
    put(&mut n, 1);
    assert!(get(&mut n, 1).is_none());
}

#[test]
fn a_failed_seal_forgets_the_open_region_and_defaults_are_sane() {
    let dev = MemDevice::new(8 * REGION as usize);
    let mut n = Nvme::open(Arc::new(dev.clone()), &settings());
    for i in 0..3 {
        put(&mut n, i);
    }
    dev.fail_writes(true);
    n.seal();
    assert!(n.disabled());
    assert!(get(&mut n, 0).is_none());
    n.seal();
    let d = NvmeSettings::default();
    assert_eq!((d.region_bytes, d.flush_bytes), (64 << 20, 1 << 20));
}
