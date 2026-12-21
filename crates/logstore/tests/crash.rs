//! AC-11: crashed at any point, losing every unsynced write and tearing the last one kept, a
//! reopen returns a prefix of the history that holds everything synced; a torn or garbage tail
//! is cut by its CRC; a flipped bit in a synced record before the tail is corruption.

mod common;

use common::{Model, Op, first_diff, same};
use pscale_logstore::{LogStore, OpenError, Options};
use pscale_sim::{Entropy, SimDisk};

const SEEDS: u64 = 300;

fn small() -> Options {
    Options {
        file_bytes: 32 << 10,
    }
}

/// Runs random operations, crashing now and then: between flushes, inside a flush whose write
/// landed but whose sync failed, or after a flush was begun and before it finished (its write
/// lost, torn or whole). The reopen must equal the history at the last flush that returned, or
/// at the one that failed or was in flight.
fn run(seed: u64) {
    let mut rng = Entropy::new(seed);
    let (mut store, _) = LogStore::open(SimDisk::new(), small()).unwrap();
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
            disk.crash(&mut rng);
            let (s, found) = LogStore::open(disk, small()).unwrap();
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
                let (s, found) = LogStore::open(disk, small()).unwrap();
                assert!(
                    same(&found, &attempted),
                    "seed {seed} step {step}: a process crash lost a written flush\n{}",
                    first_diff(&found, &attempted)
                );
                disk = s.into_disk();
                disk.crash(&mut rng);
                let (_, again) = LogStore::open(disk.clone(), small()).unwrap();
                assert!(
                    same(&again, &attempted),
                    "seed {seed} step {step}: a power loss after a reopen lost what it returned\n{}",
                    first_diff(&again, &attempted)
                );
                synced = attempted.clone();
            } else {
                disk.crash(&mut rng);
            }
            let (s, found) = LogStore::open(disk, small()).unwrap();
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
            disk.crash(&mut rng);
            let (s, found) = LogStore::open(disk, small()).unwrap();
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
    // Zero the first flush's End frame length: its padding skip runs into the next flush.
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
fn a_file_is_deleted_only_once_the_next_files_restatement_is_synced() {
    use bytes::Bytes;
    use pscale_raft::{Entry, EntryKind, HardState};
    let opts = Options {
        file_bytes: 8 << 10,
    };
    let (mut store, _) = LogStore::open(SimDisk::new(), opts).unwrap();
    let hs = HardState {
        term: 5,
        vote: Some(2),
        ..HardState::default()
    };
    let first = *store.files().last().unwrap();
    for index in 1.. {
        let e = Entry {
            term: 5,
            index,
            kind: EntryKind::Normal,
            data: Bytes::from(vec![7u8; 3000]),
        };
        store.append(9, None, &[e], Some(&hs), None);
        store.purge(9, index, 5);
        store.flush().unwrap();
        if *store.files().last().unwrap() != first {
            break;
        }
    }
    // Rotated: every entry of the old file is purged, and the new file has nothing synced. A
    // crash now must still find the group's hard state and purge point in the old file.
    let mut disk = store.into_disk();
    disk.crash(&mut Entropy::new(1));
    let (_, found) = LogStore::open(disk, opts).unwrap();
    let g = found.get(&9).expect("the group survives the rotation");
    assert_eq!(g.hard_state.term, 5);
    assert!(g.entries.is_empty());
    assert!(g.base > 0);
}

#[test]
fn a_forget_or_purge_deletes_no_file_before_its_own_flush_is_synced() {
    for forget in [true, false] {
        let opts = Options {
            file_bytes: 8 << 10,
        };
        let (mut store, _) = LogStore::open(SimDisk::new(), opts).unwrap();
        store.append(9, None, &[entry_of(1, 100)], None, None);
        for i in 1..=12 {
            store.append(0, None, &[entry_of(i, 3000)], None, None);
            store.flush().unwrap();
            store.purge(0, i, 1);
        }
        if !forget {
            store.flush().unwrap();
        }
        let first = store.files()[0];
        // A flush in flight; the record that frees the first file comes after it.
        store.append(0, None, &[entry_of(13, 10)], None, None);
        assert!(store.begin_flush().unwrap());
        if forget {
            store.forget(9);
        } else {
            store.purge(9, 1, 1);
        }
        store.finish_flush().unwrap();
        assert_eq!(store.files()[0], first, "kept until the record is synced");
        store.flush().unwrap();
        assert_ne!(store.files()[0], first, "forget {forget}: gone once it is");
    }
}

#[test]
fn a_torn_flush_after_a_cut_tail_is_cut_again_never_called_corrupt() {
    // With many groups the flush after a reopen restates several blocks; tearing it must not
    // make the earlier cut look like damage.
    let opts = Options {
        file_bytes: 1 << 20,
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
fn a_crash_after_a_reopen_that_cut_a_tail_keeps_every_hard_state() {
    use pscale_sim::LogDisk;
    let opts = Options {
        file_bytes: 1 << 20,
    };
    let (mut store, _) = LogStore::open(SimDisk::new(), opts).unwrap();
    let hs = pscale_raft::HardState {
        term: 5,
        vote: Some(1),
        ..Default::default()
    };
    store.append(0, None, &[entry_of(1, 10)], Some(&hs), None);
    store.flush().unwrap();
    store.purge(0, 1, 1);
    store.flush().unwrap();
    let mut disk = store.into_disk();
    // Garbage after the last flush: the reopen cuts it with a resume flush of its own.
    disk.write_at(1, 8192, &[0xAB; 4096]).unwrap();
    disk.sync(1).unwrap();
    let (store, found) = LogStore::open(disk, opts).unwrap();
    assert_eq!(found[&0].hard_state.vote, Some(1));
    // Dead before its restatement is flushed: the only file holding the vote must stay.
    let (_, again) = LogStore::open(store.into_disk(), opts).unwrap();
    assert_eq!(again.get(&0).map(|g| g.hard_state.vote), Some(Some(1)));
}

#[test]
fn a_purge_of_a_forgotten_group_never_counts_for_a_new_one_of_its_id() {
    let opts = Options {
        file_bytes: 8 << 10,
    };
    let (mut store, _) = LogStore::open(SimDisk::new(), opts).unwrap();
    store.append(9, None, &[entry_of(1, 10), entry_of(2, 10)], None, None);
    store.flush().unwrap();
    store.purge(9, 2, 1);
    store.forget(9);
    store.append(9, None, &[entry_of(1, 10)], None, None);
    store.flush().unwrap();
    for i in 1..=6 {
        store.append(0, None, &[entry_of(i, 3000)], None, None);
        store.flush().unwrap();
        store.purge(0, i, 1);
        store.flush().unwrap();
    }
    let (_, found) = LogStore::open(store.into_disk(), opts).unwrap();
    assert_eq!(found.get(&9).map(|g| g.entries.len()), Some(1));
}
