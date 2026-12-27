//! AC-12: one flush is one write and one `fdatasync` for every group's appends since the last;
//! on Linux the real directory is written with `O_DIRECT` in whole 4 KiB blocks, and a synced
//! block is never written again.

mod common;

use common::{Model, Op, first_diff, same};
use pscale_logstore::{BLOCK, DirDisk, LogStore, Options};
use pscale_sim::{Entropy, SimDisk};

#[test]
fn one_flush_is_one_write_and_one_sync_for_every_group() {
    let (mut store, _) = LogStore::open(SimDisk::new(), Options::default()).unwrap();
    let mut model = Model::default();
    let before = store.disk().stats();
    for g in 0..50 {
        model
            .apply(
                &Op::Append {
                    group: g,
                    from: 1,
                    n: 2,
                    term: 1,
                },
                &mut store,
            )
            .unwrap();
        model
            .apply(&Op::Commit { group: g, index: 1 }, &mut store)
            .unwrap();
    }
    store.flush().unwrap();
    let after = store.disk().stats();
    // Opening wrote nothing; the flush wrote once and synced once.
    assert_eq!(after.writes - before.writes, 1);
    assert_eq!(after.syncs - before.syncs, 1);
    assert_eq!(after.bytes % BLOCK as u64, 0);
    // Nothing to flush: no I/O.
    store.flush().unwrap();
    assert_eq!(store.disk().stats(), after);
}

fn history(dir: &std::path::Path, open: fn(&std::path::Path) -> DirDisk) {
    let mut rng = Entropy::new(3);
    let opts = Options {
        file_bytes: 64 << 10,
        ..Options::default()
    };
    let (mut store, _) = LogStore::open(open(dir), opts).unwrap();
    let mut model = Model::default();
    for _ in 0..300 {
        let op = model.random_op(&mut rng, 4);
        model.apply(&op, &mut store).unwrap();
    }
    store.flush().unwrap();
    drop(store);
    let (_, found) = LogStore::open(open(dir), opts).unwrap();
    assert!(same(&found, &model), "{}", first_diff(&found, &model));
}

#[cfg(target_os = "linux")]
#[test]
fn a_real_directory_with_direct_io_returns_its_history() {
    let dir = tempfile::tempdir().unwrap();
    let disk = DirDisk::open_direct(dir.path()).unwrap();
    assert!(disk.is_direct());
    history(dir.path(), |p| DirDisk::open_direct(p).unwrap());
    // The files are whole blocks.
    for e in std::fs::read_dir(dir.path()).unwrap() {
        let len = e.unwrap().metadata().unwrap().len();
        assert_eq!(len % BLOCK as u64, 0);
    }
}

/// A small write past the end is followed by zeros, which the next ones overwrite, so that their
/// syncs change no metadata; a large one is not.
#[test]
fn small_writes_go_into_blocks_filled_before() {
    use pscale_sim::LogDisk;
    const FILL: u64 = 512 << 10;
    for open in [DirDisk::open_direct, DirDisk::open_buffered] {
        let dir = tempfile::tempdir().unwrap();
        let mut disk = open(dir.path()).unwrap();
        disk.create(1).unwrap();
        let path = dir.path().join(format!("{:016x}.log", 1));
        let len = || std::fs::metadata(&path).unwrap().len();
        let mut block = pscale_logstore::AlignedBuf::default();
        block.vec().resize(BLOCK, 7);
        let ends: Vec<u64> = (0..FILL / BLOCK as u64 + 1)
            .map(|i| {
                disk.write_at(1, i * BLOCK as u64, block.data()).unwrap();
                len()
            })
            .collect();
        let (last, before) = ends.split_last().unwrap();
        // The write that ends where the zeros do has none left to write over, and adds none.
        assert!(before.iter().all(|&l| l == FILL), "{before:?}");
        assert_eq!(*last, 2 * FILL);
        let mut all = Vec::new();
        disk.read_all(1, &mut all).unwrap();
        let (data, zeros) = all.split_at(FILL as usize + BLOCK);
        assert!(data.iter().all(|&b| b == 7) && zeros.iter().all(|&b| b == 0));
        let mut large = pscale_logstore::AlignedBuf::default();
        large.vec().resize(128 << 10, 8);
        disk.write_at(1, 2 * FILL, large.data()).unwrap();
        assert_eq!(
            len(),
            2 * FILL + (128 << 10),
            "no zeros after a large write"
        );
    }
}

#[test]
fn a_buffered_directory_returns_its_history() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!DirDisk::open_buffered(dir.path()).unwrap().is_direct());
    history(dir.path(), |p| DirDisk::open_buffered(p).unwrap());
}

#[test]
fn a_flush_never_rewrites_a_synced_block() {
    // SimDisk::new refuses any write below a file's synced length; a long random history
    // passing through it is the check.
    let mut rng = Entropy::new(11);
    let (mut store, _) = LogStore::open(SimDisk::new(), Options::default()).unwrap();
    let mut model = Model::default();
    for _ in 0..2_000 {
        let op = model.random_op(&mut rng, 8);
        model.apply(&op, &mut store).unwrap();
    }
    store.flush().unwrap();
    assert!(store.disk().no_rewrite);
}

#[test]
fn a_directory_lists_only_log_files_and_removes_them() {
    use pscale_sim::LogDisk;
    let dir = tempfile::tempdir().unwrap();
    let mut disk = DirDisk::open_buffered(dir.path()).unwrap();
    disk.create(0x2a).unwrap();
    disk.write_at(0x2a, 0, &[1u8; BLOCK]).unwrap();
    disk.sync(0x2a).unwrap();
    std::fs::write(dir.path().join("notes.txt"), b"not a log").unwrap();
    std::fs::write(dir.path().join("zz.log"), b"not a log id").unwrap();
    assert_eq!(disk.list().unwrap(), vec![0x2a]);
    disk.remove(0x2a).unwrap();
    assert!(disk.list().unwrap().is_empty());
    assert!(disk.remove(0x2a).is_err(), "already gone");
}
