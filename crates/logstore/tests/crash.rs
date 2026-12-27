//! AC-11: crashed at any point, losing every unsynced write and tearing the last one kept, a
//! reopen returns a prefix of the history that holds everything synced; a torn or garbage tail
//! is cut by its CRC; a flipped bit in a synced record before the tail is corruption.

mod common;

use common::{Model, Op, crash, first_diff, same};
use pscale_logstore::{LogStore, OpenError, Options};
use pscale_raft::{Entry, EntryKind};
use pscale_sim::{Entropy, LogDisk, SimDisk};

const SEEDS: u64 = 300;

/// Every other seed lends most payloads to the disk.
fn small(seed: u64) -> Options {
    Options {
        file_bytes: 32 << 10,
        lend_from: [usize::MAX, 14][seed as usize % 2],
    }
}

/// Runs random operations, crashing now and then: between flushes, inside a flush whose write
/// landed but whose sync failed, or after a flush was begun and before it finished (its write
/// lost, torn or whole). The reopen must equal the history at the last flush that returned, or
/// at the one that failed or was in flight.
fn run(seed: u64) {
    let mut rng = Entropy::new(seed);
    let (mut store, _) = LogStore::open(SimDisk::new(), small(seed)).unwrap();
    let mut model = Model::default();
    let mut synced = model.clone();
    for step in 0..500 {
        let op = model.random_op(&mut rng, 5);
        if matches!(op, Op::Flush) && store.is_dirty() && rng.chance(0.1) {
            // The write lands, the sync fails, then the node dies.
            store.disk_mut().fail_after_write = true;
            let attempted = {
                model.apply(&op, &mut store).unwrap_err();
                model.clone()
            };
            assert!(store.flush().is_err(), "a failed store refuses flushes");
            let mut disk = store.into_disk();
            crash(&mut disk, &mut rng);
            let (s, found) = LogStore::open(disk, small(seed)).unwrap();
            assert!(
                same(&found, &synced) || same(&found, &attempted),
                "seed {seed} step {step}: not the synced or the attempted history\n{}",
                first_diff(&found, &synced)
            );
            model = if same(&found, &synced) {
                synced.clone()
            } else {
                attempted
            };
            synced = model.clone();
            store = s;
            continue;
        }
        if matches!(op, Op::Flush) && store.is_dirty() && rng.chance(0.1) {
            // Written, not yet synced; maybe more appends for the next flush; then a crash.
            assert!(store.begin_flush().unwrap());
            assert!(store.in_flight());
            let attempted = model.clone();
            if rng.chance(0.5) {
                // Appends, purges and forgets for the next flush meanwhile.
                for _ in 0..1 + rng.below(4) {
                    let more = model.random_op(&mut rng, 5);
                    if !matches!(more, Op::Flush) {
                        model.apply(&more, &mut store).unwrap();
                    }
                }
            }
            if rng.chance(0.3) {
                // The flush finishes: it is synced, and a file may go on its records alone.
                store.finish_flush().unwrap();
                synced = attempted.clone();
            }
            let mut disk = store.into_disk();
            if rng.chance(0.3) {
                // Only the process died: its unsynced write is still readable, and what the
                // reopen returns must then survive a power loss.
                let (s, found) = LogStore::open(disk, small(seed)).unwrap();
                assert!(
                    same(&found, &attempted),
                    "seed {seed} step {step}: a process crash lost a written flush\n{}",
                    first_diff(&found, &attempted)
                );
                disk = s.into_disk();
                crash(&mut disk, &mut rng);
                let (_, again) = LogStore::open(disk.clone(), small(seed)).unwrap();
                assert!(
                    same(&again, &attempted),
                    "seed {seed} step {step}: a power loss after a reopen lost what it returned\n{}",
                    first_diff(&again, &attempted)
                );
                synced = attempted.clone();
            } else {
                crash(&mut disk, &mut rng);
            }
            let (s, found) = LogStore::open(disk, small(seed)).unwrap();
            assert!(
                same(&found, &synced) || same(&found, &attempted),
                "seed {seed} step {step}: an unfinished flush left neither history\n{}",
                first_diff(&found, &synced)
            );
            model = if same(&found, &synced) {
                synced.clone()
            } else {
                attempted
            };
            synced = model.clone();
            store = s;
            continue;
        }
        model.apply(&op, &mut store).unwrap();
        if matches!(op, Op::Flush) {
            synced = model.clone();
        }
        if rng.chance(0.02) {
            let mut disk = store.into_disk();
            crash(&mut disk, &mut rng);
            let (s, found) = LogStore::open(disk, small(seed)).unwrap();
            assert!(
                same(&found, &synced),
                "seed {seed} step {step}: lost a synced write\n{}",
                first_diff(&found, &synced)
            );
            model = synced.clone();
            store = s;
        }
    }
}

#[test]
fn a_crash_anywhere_keeps_a_prefix_holding_every_synced_flush() {
    for seed in 0..SEEDS {
        run(seed);
    }
}

fn some_history(store: &mut LogStore<SimDisk>, model: &mut Model, flushes: usize) {
    for i in 0..flushes {
        let from = model.last(0) + 1;
        model
            .apply(
                &Op::Append {
                    group: (i % 2) as u64,
                    from: model.last((i % 2) as u64) + 1,
                    n: 3,
                    term: 1,
                },
                store,
            )
            .unwrap();
        let _ = from;
        store.flush().unwrap();
    }
}

#[test]
fn garbage_after_the_last_flush_is_cut_and_writing_resumes() {
    let (mut store, _) = LogStore::open(SimDisk::new(), Options::default()).unwrap();
    let mut model = Model::default();
    some_history(&mut store, &mut model, 5);
    let file = *store.files().last().unwrap();
    let mut disk = store.into_disk();
    // An unsynced partial flush: garbage past the data.
    let end = disk.contents(file).unwrap().len() as u64;
    disk.no_rewrite = false;
    pscale_sim::LogDisk::write_at(&mut disk, file, end, &[0x5a; 300]).unwrap();
    let (mut store, found) = LogStore::open(disk, Options::default()).unwrap();
    assert!(same(&found, &model), "{}", first_diff(&found, &model));
    // More history after the cut, then a reopen: the cut is recognised again, not taken for
    // corruption, because the new file resumes from it.
    some_history(&mut store, &mut model, 3);
    let disk = store.into_disk();
    let (_, found) = LogStore::open(disk, Options::default()).unwrap();
    assert!(same(&found, &model), "{}", first_diff(&found, &model));
}

#[test]
fn a_flipped_bit_in_a_synced_record_before_the_tail_is_corruption() {
    for bit in 0..8 {
        let (mut store, _) = LogStore::open(SimDisk::new(), Options::default()).unwrap();
        let mut model = Model::default();
        some_history(&mut store, &mut model, 4);
        let file = *store.files().last().unwrap();
        let mut disk = store.into_disk();
        // A byte inside the first flush, which later flushes follow.
        disk.flip(file, 40 + bit as u64, bit);
        match LogStore::open(disk, Options::default()) {
            Err(OpenError::Corrupt { file: f, offset }) => {
                assert_eq!((f, offset), (file, 0));
            }
            other => panic!(
                "bit {bit}: expected corruption, got {:?}",
                other.map(|r| r.1)
            ),
        }
    }
}

fn entry_of(index: u64, len: usize) -> pscale_raft::Entry {
    pscale_raft::Entry {
        term: 1,
        index,
        kind: pscale_raft::EntryKind::Normal,
        data: bytes::Bytes::from(vec![index as u8; len]),
    }
}

/// A store whose second flush is three frames of exactly one block each (4,050 bytes of data
/// plus framing), with `third` adding one more flush after it; the middle block of the second
/// flush (offset 8192) is then zeroed, as if it never landed.
fn damaged(third: bool) -> SimDisk {
    let (mut store, _) = LogStore::open(SimDisk::new(), Options::default()).unwrap();
    store.append(0, None, &[entry_of(1, 10)], None, None);
    store.flush().unwrap();
    let big: Vec<_> = (2..=4).map(|i| entry_of(i, 4050)).collect();
    store.append(0, None, &big, None, None);
    store.flush().unwrap();
    if third {
        store.append(0, None, &[entry_of(5, 10)], None, None);
        store.flush().unwrap();
    }
    let file = *store.files().last().unwrap();
    let mut disk = store.into_disk();
    disk.no_rewrite = false;
    pscale_sim::LogDisk::write_at(&mut disk, file, 8192, &[0; 4096]).unwrap();
    disk
}

#[test]
fn a_tail_whose_blocks_landed_out_of_order_is_cut_not_called_corrupt() {
    let (_, found) = LogStore::open(damaged(false), Options::default()).unwrap();
    assert_eq!(found[&0].entries.len(), 1, "the unfinished flush is cut");
}

#[test]
fn the_same_damage_before_a_later_flush_is_corruption() {
    match LogStore::open(damaged(true), Options::default()) {
        Err(OpenError::Corrupt { offset, .. }) => assert_eq!(offset, 8192),
        other => panic!("expected corruption, got {:?}", other.map(|r| r.1)),
    }
}

#[test]
fn a_missing_middle_file_is_refused() {
    let opts = Options {
        file_bytes: 8 << 10,
        ..Options::default()
    };
    let (mut store, _) = LogStore::open(SimDisk::new(), opts).unwrap();
    for i in 1..=12 {
        store.append(0, None, &[entry_of(i, 3000)], None, None);
        store.flush().unwrap();
    }
    let files = store.files();
    assert!(files.len() >= 4);
    let mut disk = store.into_disk();
    pscale_sim::LogDisk::remove(&mut disk, files[2]).unwrap();
    match LogStore::open(disk, opts) {
        Err(OpenError::Missing { file }) => assert_eq!(file, files[2]),
        other => panic!("expected a missing file, got {:?}", other.map(|r| r.1)),
    }
}

#[test]
fn a_missing_first_file_is_a_gap_in_the_group_it_held() {
    let opts = Options {
        file_bytes: 8 << 10,
        ..Options::default()
    };
    let (mut store, _) = LogStore::open(SimDisk::new(), opts).unwrap();
    for i in 1..=12 {
        store.append(0, None, &[entry_of(i, 3000)], None, None);
        store.flush().unwrap();
    }
    let files = store.files();
    let mut disk = store.into_disk();
    // No purge covers the entries the first file held: their loss is a gap, not a cut.
    pscale_sim::LogDisk::remove(&mut disk, files[0]).unwrap();
    match LogStore::open(disk, opts) {
        Err(e @ OpenError::Gap { group: 0 }) => {
            assert_eq!(e.to_string(), "log store lost entries of group 0");
        }
        other => panic!("expected a gap, got {:?}", other.map(|r| r.1)),
    }
}

#[test]
fn open_errors_say_what_failed() {
    let io: OpenError = std::io::Error::other("disk gone").into();
    assert_eq!(io.to_string(), "log store I/O: disk gone");
    assert_eq!(
        OpenError::Missing { file: 3 }.to_string(),
        "log store file 3 is missing"
    );
    assert_eq!(
        OpenError::Corrupt {
            file: 3,
            offset: 4096
        }
        .to_string(),
        "log store corrupt: file 3 at 4096"
    );
}

#[test]
fn a_flush_whose_end_does_not_count_its_records_is_damage() {
    let (mut store, _) = LogStore::open(SimDisk::new(), Options::default()).unwrap();
    for i in 1..=3 {
        store.append(0, None, &[entry_of(i, 10)], None, None);
        store.flush().unwrap();
    }
    let file = *store.files().last().unwrap();
    let mut disk = store.into_disk();
    // Zero the first flush's End frame length: the flush has no end, and another follows it.
    let img = disk.contents(file).unwrap().to_vec();
    let end_at = {
        // The entry frame: 8 header + 9 + 8*3 + 1 + 4 + 10 = 56 bytes; End follows it.
        56
    };
    assert_ne!(&img[end_at..end_at + 4], &[0; 4]);
    disk.no_rewrite = false;
    pscale_sim::LogDisk::write_at(&mut disk, file, end_at as u64, &[0; 4]).unwrap();
    assert!(matches!(
        LogStore::open(disk, Options::default()),
        Err(OpenError::Corrupt { .. })
    ));
}

#[test]
fn a_torn_flush_after_a_cut_tail_is_cut_again_never_called_corrupt() {
    // With many groups the flush after a reopen restates several blocks; tearing it must not
    // make the earlier cut look like damage.
    let opts = Options {
        file_bytes: 1 << 20,
        ..Options::default()
    };
    // Before the cut's own synced flush, seed 1135 was reported corrupt.
    for seed in 0..1200 {
        let mut rng = Entropy::new(seed);
        let (mut store, _) = LogStore::open(SimDisk::new(), opts).unwrap();
        let mut model = Model::default();
        for group in 0..300 {
            // Hard states of varied sizes, so some frame starts on a block boundary.
            let term = rng.below(100);
            model
                .apply(&Op::HardState { group, term }, &mut store)
                .unwrap();
        }
        store.flush().unwrap();
        for i in 1..=8 {
            store.append(0, None, &[entry_of(i, 3000)], None, None);
        }
        assert!(store.begin_flush().unwrap());
        let mut disk = store.into_disk();
        disk.crash(&mut rng);
        let (mut store, _) = LogStore::open(disk, opts).unwrap();
        if store.is_dirty() {
            assert!(store.begin_flush().unwrap());
        }
        let mut disk = store.into_disk();
        disk.crash(&mut rng);
        if let Err(e) = LogStore::open(disk, opts) {
            panic!("seed {seed}: {e}");
        }
    }
}

#[test]
fn a_lost_synced_block_before_a_later_flush_is_corruption() {
    use pscale_sim::LogDisk;
    let (mut store, _) = LogStore::open(SimDisk::new(), Options::default()).unwrap();
    for i in 1..=3 {
        store.append(0, None, &[entry_of(i, 100)], None, None);
        assert!(store.is_dirty());
        store.flush().unwrap();
        assert!(!store.is_dirty() && !store.in_flight());
    }
    let file = store.files()[0];
    let mut disk = store.into_disk();
    // The second flush's block reads as zeros; the third, synced after it, survives.
    disk.no_rewrite = false;
    disk.write_at(file, 4096, &[0; 4096]).unwrap();
    disk.sync(file).unwrap();
    assert!(matches!(
        LogStore::open(disk, Options::default()),
        Err(OpenError::Corrupt { offset: 4096, .. })
    ));
}

#[test]
fn damage_before_a_reopen_is_still_corruption_once_later_flushes_follow() {
    let (mut store, _) = LogStore::open(SimDisk::new(), Options::default()).unwrap();
    for i in 1..=3 {
        store.append(0, None, &[entry_of(i, 100)], None, None);
        store.flush().unwrap();
    }
    let (mut store, _) = LogStore::open(store.into_disk(), Options::default()).unwrap();
    store.append(0, None, &[entry_of(4, 100)], None, None);
    store.flush().unwrap();
    let first = store.files()[0];
    let mut disk = store.into_disk();
    // A bit of the last flush before the reopen: the flushes after the reopen number above it.
    disk.flip(first, 2 * 4096 + 40, 1);
    assert!(matches!(
        LogStore::open(disk, Options::default()),
        Err(OpenError::Corrupt { .. })
    ));
}

/// A flush is padded to a whole block, by 0 to 4,095 bytes. However few, the next flush is read
/// from its block on: 1 to 3 bytes once were read as part of its first record's length, which
/// made a synced log corrupt, or cut its last flush.
#[test]
fn a_flush_padded_by_any_number_of_bytes_is_followed_by_the_next() {
    for len in 0..4096 {
        let (mut store, _) = LogStore::open(SimDisk::new(), Options::default()).unwrap();
        let entry = |index, len| Entry {
            term: 1,
            index,
            kind: EntryKind::Normal,
            data: vec![index as u8; len].into(),
        };
        let log = [entry(1, len), entry(2, 5_000), entry(3, 9)];
        for (i, e) in log.iter().enumerate() {
            store.append(1, None, std::slice::from_ref(e), None, None);
            store.flush().unwrap();
            let (_, found) = LogStore::open(store.disk().clone(), Options::default())
                .unwrap_or_else(|e| panic!("{len} bytes, flush {i}: {e}"));
            assert!(found[&1].entries == log[..=i], "{len} bytes, flush {i}");
        }
        // The same with the second flush torn, cut and written again.
        let (mut store, _) = LogStore::open(SimDisk::new(), Options::default()).unwrap();
        store.append(1, None, &log[..1], None, None);
        store.flush().unwrap();
        store.append(1, None, &log[1..2], None, None);
        assert!(store.begin_flush().unwrap());
        let mut disk = store.into_disk();
        disk.crash(&mut Entropy::new(len as u64));
        let (mut store, found) = LogStore::open(disk, Options::default()).unwrap();
        let kept = found[&1].entries.len();
        assert!(found[&1].entries == log[..kept] && kept > 0, "{len} bytes");
        store.append(1, None, &log[kept..], None, None);
        store.flush().unwrap();
        let (_, found) = LogStore::open(store.into_disk(), Options::default()).unwrap();
        assert!(found[&1].entries == log, "{len} bytes, after a cut");
    }
}

/// The flush that fills a file is torn after the next file was made, or a reopen dies before its
/// resume is synced: an empty file lies between the cut tail and where writing goes on.
#[test]
fn a_tail_cut_before_an_empty_file_is_never_called_corrupt() {
    let options = || Options {
        file_bytes: 8 << 10,
        ..Options::default()
    };
    let entry = |index, len| Entry {
        term: 1,
        index,
        kind: EntryKind::Normal,
        data: vec![index as u8; len].into(),
    };
    let mut cut = 0;
    for seed in 0..200 {
        let mut rng = Entropy::new(seed);
        let (mut store, _) = LogStore::open(SimDisk::new(), options()).unwrap();
        store.append(1, None, &[entry(1, 100)], None, None);
        store.flush().unwrap();
        store.append(1, None, &[entry(2, 20_000)], None, None);
        assert!(store.begin_flush().unwrap());
        let mut disk = store.into_disk();
        disk.crash(&mut rng);
        // Reopens that die at once: whole, or before anything of the resume is synced.
        for _ in 0..rng.below(3) {
            let last = disk.list().unwrap().pop().unwrap();
            disk = LogStore::open(disk, options()).unwrap().0.into_disk();
            if rng.chance(0.5) {
                disk.remove(last + 1).unwrap();
                disk.create(last + 1).unwrap();
            }
        }
        let (mut store, found) = LogStore::open(disk, options()).unwrap();
        let mut log = found[&1].entries.clone();
        cut += usize::from(log.len() == 1);
        for i in log.len() as u64 + 1..6 {
            log.push(entry(i, 3_000));
            store.append(1, None, &log[i as usize - 1..], None, None);
            store.flush().unwrap();
            let (_, found) = LogStore::open(store.disk().clone(), options())
                .unwrap_or_else(|e| panic!("seed {seed}: {e}"));
            assert!(found[&1].entries == log, "seed {seed}: entry {i} lost");
        }
    }
    assert!(cut > 50, "the tail is torn in many runs: {cut}");
}
