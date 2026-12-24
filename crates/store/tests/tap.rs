//! Taps on a store whose memory is folded into files (AC-50, AC-56): the rows that a tap brought, over
//! those of the freeze it began at, are the rows a scan gives, through folds and restarts.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod common;

use std::collections::BTreeMap;

use cell::{Cell, small};
use common::{DB, begin, dump, key, run};
use pscale_bucket::{Tap, Tapped, Untapped};
use pscale_sim::Entropy;
use pscale_sst::KeyRange;
use pscale_store::Store;
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::Layout;

type Rows = BTreeMap<String, String>;

fn all() -> KeyRange {
    KeyRange {
        start: key(""),
        end: Some((DB + 1).to_be_bytes().to_vec()),
    }
}

/// An index in small: the rows, and what they were at each freeze.
#[derive(Default)]
struct Mirror {
    rows: Rows,
    at: BTreeMap<u64, Rows>,
}

impl Mirror {
    fn follow(&mut self, tap: &mut Tap) -> Result<(), Untapped> {
        loop {
            let some = tap.take()?;
            if some.is_empty() {
                return Ok(());
            }
            for e in some.iter() {
                match e {
                    Tapped::Row { key, value, .. } => {
                        let text = |b: &[u8]| String::from_utf8(b.to_vec()).unwrap();
                        let key = text(&key[8..]);
                        match value {
                            Some(v) => self.rows.insert(key, text(v)),
                            None => self.rows.remove(&key),
                        };
                    }
                    Tapped::Freeze(i) => {
                        self.at.insert(i, self.rows.clone());
                    }
                }
            }
        }
    }
}

/// A tap from where the files are, and what the rows were there.
async fn anew(s: &Store, seen: &BTreeMap<u64, Rows>) -> (Mirror, Tap) {
    let files = s.files_at(&key("")).await.unwrap();
    let after = files.map_or(0, |f| f.manifest().freeze_index);
    let mirror = Mirror {
        rows: if after == 0 {
            Rows::new()
        } else {
            seen[&after].clone()
        },
        at: BTreeMap::new(),
    };
    (mirror, s.tap(&all(), after, usize::MAX).unwrap().unwrap())
}

#[test]
fn a_tap_and_the_files_have_every_row_through_folds_and_restarts() {
    let mut folded = 0;
    for seed in 0..60 {
        run(async {
            let mut rng = Entropy::new(seed);
            let mut cell = Cell::default();
            if seed % 2 == 1 {
                // In a bucket that is not the node's first.
                cell.layout = Layout::new([(0, 1), (DB, 7)]);
            }
            let mut s = cell.open(small());
            let mut seen = BTreeMap::new();
            let (mut mirror, mut tap) = anew(&s, &seen).await;
            for i in 0..20 + rng.below(60) {
                match rng.below(12) {
                    0..8 => {
                        let t = begin(&s, ReadCommitted);
                        for _ in 0..1 + rng.below(5) {
                            let k = key(&format!("k{}", rng.below(20)));
                            let v = format!("{i}{}", "-".repeat(rng.below(90) as usize));
                            let v = (!rng.chance(0.2)).then(|| v.into_bytes());
                            t.write(&k, v.as_deref()).unwrap();
                        }
                        t.commit().await.unwrap();
                    }
                    8..10 => s.maintain().await.unwrap(),
                    10 => {
                        mirror.follow(&mut tap).unwrap();
                        seen.append(&mut mirror.at);
                        (mirror, tap) = anew(&s, &seen).await;
                    }
                    _ => {
                        mirror.follow(&mut tap).unwrap();
                        seen.append(&mut mirror.at);
                        drop(s);
                        assert_eq!(tap.take().err(), Some(Untapped::Gone));
                        s = cell.open(small());
                        (mirror, tap) = anew(&s, &seen).await;
                    }
                }
                if rng.chance(0.5) {
                    mirror.follow(&mut tap).unwrap();
                    assert_eq!(Rows::from_iter(dump(&s).await), mirror.rows, "seed {seed}");
                }
            }
            folded += seen.len();
        });
    }
    assert!(folded > 60, "it folds: {folded}");
}

/// Whoever read the files before a fold took their place begins again.
#[test]
fn a_tap_for_files_that_were_replaced_is_refused() {
    run(async {
        let mut cell = Cell::default();
        let s = cell.open(small());
        assert!(s.files_at(&key("")).await.unwrap().is_none());
        for i in 0..40 {
            let t = begin(&s, ReadCommitted);
            t.write(&key(&format!("k{i}")), Some(&[b'v'; 90])).unwrap();
            t.commit().await.unwrap();
        }
        s.maintain().await.unwrap();
        let after = s
            .files_at(&key(""))
            .await
            .unwrap()
            .unwrap()
            .manifest()
            .freeze_index;
        assert!(after > 0);
        let tap = |after| s.tap(&all(), after, usize::MAX).unwrap().map(|_| ());
        assert_eq!(tap(0), Err(Untapped::TooLate));
        assert_eq!(tap(after + 1), Err(Untapped::TooLate));
        assert_eq!(tap(after), Ok(()));
    });
}
