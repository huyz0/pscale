//! The directory of databases by itself.

#[path = "../../store/tests/common/mod.rs"]
mod common;

use common::{Disk, open, run};
use pscale_catalog::Directory;
use pscale_txn::SPREAD;

/// AC-53. An id says whether its database is spread, and that bit is not counted, now or after a
/// restart.
#[test]
fn ids_are_counted_without_the_bit_of_spread_databases() {
    run(async {
        let store = open(&Disk::default());
        let dir = Directory::open(store.clone()).await.unwrap();
        let first = dir.create("a", false, |_| 1).await.unwrap().id;
        let s = dir.create("s", true, |id| id).await.unwrap();
        assert_eq!(s.id, (first + 1) | SPREAD);
        assert_eq!((s.group, dir.find("s").await.unwrap()), (s.id, Some(s)));
        assert_eq!(dir.create("b", false, |_| 1).await.unwrap().id, first + 2);
        let dir = Directory::open(store).await.unwrap();
        assert_eq!(dir.create("c", false, |_| 1).await.unwrap().id, first + 3);
    });
}
