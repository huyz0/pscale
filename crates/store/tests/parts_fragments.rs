//! Fragments of plans that run over a transaction's parts on other nodes. What runs them here reads the rows
//! whose keys begin with the code, some at a time.

#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod cluster;
mod common;
mod spanning;

use std::ops::Bound::{Excluded, Included};
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::task::{Context, Waker};
use std::time::Duration;

use bytes::Bytes;
use cluster::World;
use common::run;
use pscale_raft::NodeId;
use pscale_store::{Chunk, Elsewhere, Ended, Fragment, Fragments, Later, Led, Over, StoreError};
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead};
use pscale_txn::TxnError;
use spanning::{DB, apart, begin, key};

/// How many go on, how many began, and how many chunks they made.
#[derive(Clone, Default)]
struct Counts(Arc<[AtomicU64; 3]>);

impl Counts {
    fn get(&self) -> [u64; 3] {
        [0, 1, 2].map(|i| self.0[i].load(SeqCst))
    }
}

/// The end of the code of one that never answers.
const STUCK: &[u8] = b"stuck";

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

struct Reads(Counts);

struct Read {
    over: Over,
    from: Vec<u8>,
    to: Vec<u8>,
    chunk: Chunk,
    counts: Counts,
}

impl Fragments for Reads {
    fn version(&self) -> u32 {
        7
    }

    fn begin(&self, over: Over, code: Bytes) -> Box<dyn Fragment> {
        assert_eq!(over.db, DB);
        self.0.0[0].fetch_add(1, SeqCst);
        self.0.0[1].fetch_add(1, SeqCst);
        Box::new(Read {
            over,
            from: code.to_vec(),
            to: [&code[..], &[0xff]].concat(),
            chunk: Chunk::new(),
            counts: self.0.clone(),
        })
    }
}

impl Fragment for Read {
    fn next<'a>(&'a mut self, out: &'a mut Vec<u8>) -> Later<'a, bool> {
        Box::pin(async {
            self.counts.0[2].fetch_add(1, SeqCst);
            if self.from.ends_with(STUCK) {
                std::future::pending::<()>().await;
            }
            let (from, to) = (Included(&self.from[..]), Excluded(&self.to[..]));
            let read = self
                .over
                .txn
                .scan(self.over.view, from, to, &mut self.chunk);
            read.await.unwrap();
            for i in 0..self.chunk.len() {
                out.extend_from_slice(self.chunk.row(i).1);
            }
            self.chunk.more()
        })
    }
}

impl Drop for Read {
    fn drop(&mut self) {
        self.counts.0[0].fetch_sub(1, SeqCst);
    }
}

/// Three nodes that each lead one of three groups and run fragments.
fn world() -> (World, Vec<NodeId>, Counts) {
    let (w, leaders) = apart(3);
    let counts = Counts::default();
    for node in &leaders {
        let with = Arc::new(Reads(counts.clone()));
        w.store(*node, 1).run_fragments(with);
    }
    w.net.lock().unwrap().pipes.knows = 7;
    (w, leaders, counts)
}

async fn put(w: &mut World, t: &pscale_store::Txn, rows: impl Iterator<Item = (Vec<u8>, u8)>) {
    let put = async {
        t.view().unwrap();
        let at = t.at(2).await.unwrap();
        for (k, v) in rows {
            at.write(&k, Some(&[v])).await.unwrap();
        }
    };
    w.until(put).await;
}

/// Rows of group 2, whose values are the last digits of their numbers.
async fn fill(w: &mut World, leader: NodeId, n: usize) {
    let t = begin(w, leader, ReadCommitted);
    put(
        w,
        &t,
        (0..n).map(|i| (key(2, format!("{i:05}")), (i % 10) as u8)),
    )
    .await;
    assert_eq!(w.until(t.commit()).await, Ok(Ended::Committed));
}

async fn all(mut f: Elsewhere) -> Result<Vec<u8>, StoreError> {
    let mut out = Vec::new();
    while let Some(b) = f.next().await? {
        out.extend_from_slice(&b);
    }
    Ok(out)
}

#[test]
fn a_fragment_gives_its_rows_in_chunks() {
    run(async {
        let (mut w, leaders, counts) = world();
        fill(&mut w, leaders[0], 3_000).await;
        let t = begin(&w, leaders[0], ReadCommitted);
        let v = t.view().unwrap();
        assert_eq!(w.until(t.led(1)).await, Ok(Led::Here));
        assert_eq!(w.until(t.led(2)).await, Ok(Led::There(7)));
        let got = w
            .until(async { all(t.fragment(2, v, &key(2, "")).await?).await })
            .await;
        let want: Vec<u8> = (0..3_000).map(|i| (i % 10) as u8).collect();
        assert_eq!(got, Ok(want));
        let [open, began, chunks] = counts.get();
        assert_eq!((open, began), (0, 1));
        assert!((2..6).contains(&chunks), "{chunks} chunks");
        // One of rows that are led here is for the caller to run.
        let here = w.until(t.fragment(1, v, &key(1, ""))).await;
        assert!(here.is_err());
    });
}

/// It sees what its transaction wrote before the statement and not what the statement writes, whatever goes
/// between its chunks, and a cursor sees less.
#[test]
fn a_fragment_reads_at_the_view_of_its_statement() {
    run(async {
        let (mut w, leaders, _) = world();
        fill(&mut w, leaders[0], 2_500).await;
        let t = begin(&w, leaders[0], RepeatableRead);
        let before = t.view().unwrap();
        let _pin = t.pin(before).unwrap();
        put(&mut w, &t, [(key(2, "00001"), 77)].into_iter()).await;
        t.statement().unwrap();
        let now = t.view().unwrap();
        let begun = async {
            let f = t.fragment(2, now, &key(2, "")).await.unwrap();
            let old = t.fragment(2, before, &key(2, "")).await.unwrap();
            // The statement writes a row that the first chunk had, and one that comes later.
            let at = t.at(2).await.unwrap();
            at.write(&key(2, "00002"), Some(&[88])).await.unwrap();
            at.write(&key(2, "02400"), Some(&[88])).await.unwrap();
            // One that begins only then.
            let late = t.fragment(2, now, &key(2, "")).await.unwrap();
            let now = all(f).await.unwrap();
            assert_eq!(all(late).await.unwrap(), now);
            (now, all(old).await.unwrap())
        };
        let (now, old) = w.until(begun).await;
        assert_eq!((now.len(), old.len()), (2_500, 2_500));
        assert_eq!((&now[..3], now[2_400]), (&[0, 77, 2][..], 0));
        assert_eq!((&old[..3], old[2_400]), (&[0, 1, 2][..], 0));
        let next = async {
            t.statement().unwrap();
            let v = t.view().unwrap();
            all(t.fragment(2, v, &key(2, "")).await?).await
        };
        let next = w.until(next).await.unwrap();
        assert_eq!((&next[..3], next[2_400]), (&[0, 77, 88][..], 88));
    });
}

#[test]
fn a_fragment_that_is_dropped_stops() {
    run(async {
        let (mut w, leaders, counts) = world();
        fill(&mut w, leaders[0], 5_000).await;
        let t = begin(&w, leaders[0], ReadCommitted);
        let v = t.view().unwrap();
        for read in 0..3 {
            let some = async {
                let mut f = t.fragment(2, v, &key(2, "")).await.unwrap();
                for _ in 0..read {
                    assert!(f.next().await.unwrap().is_some());
                }
                f
            };
            let f = w.until(some).await;
            w.run(ms(20));
            assert_eq!(counts.get()[0], 1, "after {read}");
            // One chunk ahead, and no more.
            let made = counts.get()[2];
            w.run(ms(50));
            assert_eq!(counts.get()[2], made);
            drop(f);
            w.run(ms(20));
            assert_eq!(counts.get()[0], 0, "after {read}");
        }
        // One that works is given up.
        let f = w.until(t.fragment(2, v, &key(2, STUCK))).await.unwrap();
        w.run(ms(20));
        assert_eq!(counts.get()[0], 1);
        drop(f);
        w.run(ms(20));
        assert_eq!(counts.get()[0], 0);
        // So is one whose reader gave up while it waited.
        for code in [key(2, STUCK), key(2, "")] {
            let mut f = w.until(t.fragment(2, v, &code)).await.unwrap();
            let mut cx = Context::from_waker(Waker::noop());
            assert!(pin!(f.next()).poll(&mut cx).is_pending());
            // What it was given is lost, so this is not its end.
            assert!(w.until(f.next()).await.is_err());
            w.run(ms(20));
            drop(f);
            w.run(ms(20));
            assert_eq!(counts.get()[0], 0);
        }
        // As when the transaction ends.
        let f = w.until(t.fragment(2, v, &key(2, ""))).await.unwrap();
        w.run(ms(20));
        assert_eq!(counts.get()[0], 1);
        drop(t);
        drop(f);
        w.run(ms(20));
        assert_eq!(counts.get()[0], 0);
    });
}

#[test]
fn a_part_has_so_many_fragments_and_no_more() {
    run(async {
        let (mut w, leaders, counts) = world();
        fill(&mut w, leaders[0], 3_000).await;
        let t = begin(&w, leaders[0], ReadCommitted);
        let v = t.view().unwrap();
        let many = async {
            let mut open = Vec::new();
            for _ in 0..64 {
                let mut f = t.fragment(2, v, &key(2, "")).await.unwrap();
                f.next().await.unwrap();
                open.push(f);
            }
            let mut f = t.fragment(2, v, &key(2, "")).await.unwrap();
            let e = f.next().await.unwrap_err();
            assert_eq!(e, StoreError::Txn(TxnError::OutOfMemory));
            open
        };
        let open = w.until(many).await;
        assert_eq!(counts.get()[1], 64);
        drop(open);
    });
}

/// A node that leads the rows and is gone takes the transaction with it, to be tried again.
#[test]
fn a_fragment_of_a_lost_node_fails() {
    run(async {
        let (mut w, leaders, _) = world();
        fill(&mut w, leaders[0], 3_000).await;
        let t = begin(&w, leaders[0], ReadCommitted);
        let v = t.view().unwrap();
        let mut f = w.until(t.fragment(2, v, &key(2, ""))).await.unwrap();
        assert!(w.until(f.next()).await.unwrap().is_some());
        w.crash(leaders[1]);
        let e = w.until(async {
            loop {
                match f.next().await {
                    Ok(Some(_)) => {}
                    other => return other,
                }
            }
        });
        assert_eq!(e.await.unwrap_err().sqlstate(), "40001");
    });
}
