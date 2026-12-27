//! Large entries, which a flush lends to the disk, and power lost before its sync.

use bytes::Bytes;
use pscale_logstore::{LogStore, Options};
use pscale_raft::{Entry, EntryKind};
use pscale_sim::{Entropy, SimDisk};

/// Entries of megabytes go to the disk in several writes. Whichever blocks of them a crash leaves, the flush is
/// there as a whole or cut as a torn tail.
#[test]
fn a_flush_of_several_writes_is_whole_or_gone() {
    let (mut kept, mut gone) = (0, 0);
    for seed in 0..60 {
        let mut rng = Entropy::new(seed);
        let (mut store, _) = LogStore::open(SimDisk::new(), Options::default()).unwrap();
        let mut entries = Vec::new();
        for _ in 0..3 {
            let first = entries.len() as u64 + 1;
            let new = |i| {
                let len = [10, 300 << 10, 1 << 20, 2_500_000][rng.below(4) as usize];
                Entry {
                    term: 1,
                    index: first + i,
                    kind: EntryKind::Normal,
                    data: Bytes::from(vec![first as u8; len]),
                }
            };
            let new: Vec<Entry> = (0..1 + seed % 3).map(new).collect();
            store.append(1, None, &new, None, None);
            assert!(store.begin_flush().unwrap());
            let before = entries.clone();
            entries.extend(new);
            let mut disk = store.into_disk();
            disk.crash_anywhere(&mut rng);
            let (reopened, found) = LogStore::open(disk, Options::default()).unwrap();
            let found = found.get(&1).map(|g| g.entries.clone()).unwrap_or_default();
            match found == entries {
                true => kept += 1,
                false => {
                    assert!(found == before, "seed {seed}: a part of a flush");
                    gone += 1;
                    entries = before;
                }
            }
            store = reopened;
        }
    }
    assert!(kept > 20 && gone > 20, "{kept} {gone}");
}
