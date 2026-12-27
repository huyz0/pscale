//! AC-10, AC-11: a file is deleted only once the records that free it are synced (purges,
//! forgets, and the next file's restatement of every group), and never on account of a group
//! that left or of a purge not yet durable.

use pscale_logstore::{LogStore, Options};
use pscale_sim::{Entropy, SimDisk};

fn entry_of(index: u64, len: usize) -> pscale_raft::Entry {
    pscale_raft::Entry {
        term: 1,
        index,
        kind: pscale_raft::EntryKind::Normal,
        data: bytes::Bytes::from(vec![index as u8; len]),
    }
}

#[test]
fn a_file_is_deleted_only_once_the_next_files_restatement_is_synced() {
    use bytes::Bytes;
    use pscale_raft::{Entry, EntryKind, HardState};
    let opts = Options {
        file_bytes: 8 << 10,
        ..Options::default()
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
            ..Options::default()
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
fn a_crash_after_a_reopen_that_cut_a_tail_keeps_every_hard_state() {
    use pscale_sim::LogDisk;
    let opts = Options {
        file_bytes: 1 << 20,
        ..Options::default()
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
        ..Options::default()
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

#[test]
fn forgetting_one_group_keeps_another_groups_pending_purge() {
    let opts = Options {
        file_bytes: 8 << 10,
        ..Options::default()
    };
    let run = |forget: bool| {
        let (mut store, _) = LogStore::open(SimDisk::new(), opts).unwrap();
        for i in 1..=12 {
            store.append(0, None, &[entry_of(i, 3000)], None, None);
            store.flush().unwrap();
        }
        // One purge in the flush in flight, one pending for the next.
        store.purge(0, 11, 1);
        store.append(0, None, &[entry_of(13, 10)], None, None);
        assert!(store.begin_flush().unwrap());
        store.purge(0, 12, 1);
        if forget {
            store.forget(77);
        }
        store.finish_flush().unwrap();
        let after_first = store.files();
        store.flush().unwrap();
        (after_first, store.files())
    };
    assert_eq!(run(true), run(false));
}
