//! A store whose data is folded into files: every read answers as if it were all in memory.

#[path = "common/batches.rs"]
mod batches;
#[path = "common/files.rs"]
#[allow(dead_code)]
mod cell;
mod common;

use std::collections::BTreeMap;
use std::ops::Bound::{Excluded, Included};
use std::time::Duration;

use batches::{many, together};
use cell::{Cell, small};
use common::{DB, begin, key, run};
use pscale_clock::Timestamp;
use pscale_sim::Entropy;
use pscale_store::{Chunk, Limits, Settings, Store, StoreError, Txn};
use pscale_txn::{BeginOptions, Insert, Isolation, LockMode, RowOp, RowOps, TxnError, View};

use Isolation::{ReadCommitted, RepeatableRead, Serializable};

async fn put(s: &Store, rows: &[(&str, Option<&str>)]) {
    let t = begin(s, ReadCommitted);
    for (k, v) in rows {
        t.write(&key(k), v.map(str::as_bytes)).unwrap();
    }
    t.commit().await.unwrap();
}

/// Folds what is in memory, whatever its size.
async fn fold(c: &Cell, s: &Store) {
    c.clock.jump(Duration::from_secs(16 * 60));
    s.maintain().await.unwrap();
}

async fn get(t: &Txn, view: View, k: &[u8]) -> Option<Vec<u8>> {
    t.read(view, k, |v| v.map(<[u8]>::to_vec)).await.unwrap()
}

/// The rows of `[from, to)`: as `view` sees them, or the newest.
async fn scan(t: &Txn, view: Option<View>, from: &[u8], to: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let rows = rows_of(t, view, (from, to), Chunk::new()).await;
    // Without their keys, and in more pieces, they are the same.
    let mut keyless = Chunk::new();
    keyless.keyless();
    keyless.expect(1);
    let values = rows_of(t, view, (from, to), keyless).await;
    assert!(values.iter().map(|r| &r.1).eq(rows.iter().map(|r| &r.1)));
    rows
}

/// The rows of a scan into `chunk`.
async fn rows_of(
    t: &Txn,
    view: Option<View>,
    (from, to): (&[u8], &[u8]),
    mut chunk: Chunk,
) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut rows = Vec::new();
    loop {
        let r = (Included(from), Excluded(to));
        match view {
            Some(v) => t.scan(v, r.0, r.1, &mut chunk).await.unwrap(),
            None => t.scan_latest(r.0, r.1, &mut chunk).await.unwrap(),
        }
        let row = |i| (chunk.row(i).0.to_vec(), chunk.row(i).1.to_vec());
        rows.extend((0..chunk.len()).map(row));
        if !chunk.more() {
            return rows;
        }
    }
}

type Model = BTreeMap<Vec<u8>, Vec<u8>>;

fn part(m: &Model, from: &[u8], to: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let r = (from <= to).then(|| m.range::<[u8], _>((Included(from), Excluded(to))));
    let rows = r.into_iter().flatten();
    rows.map(|(k, v)| (k.clone(), v.clone())).collect()
}

/// Reads of `t` agree with `m` for random keys and ranges.
async fn check(t: &Txn, view: Option<View>, m: &Model, rng: &mut Entropy) {
    let pick = |rng: &mut Entropy| key(&format!("{:03}", rng.below(80)));
    for _ in 0..4 {
        let k = pick(rng);
        let got = match view {
            Some(v) => get(t, v, &k).await,
            None => t.read_latest(&k, |v| v.map(<[u8]>::to_vec)).await.unwrap(),
        };
        assert_eq!(got.as_ref(), m.get(&k), "{:?}", k.escape_ascii());
    }
    if let Some(v) = view {
        let keys: Vec<_> = (0..rng.below(100)).map(|_| pick(rng)).collect();
        let want = keys
            .iter()
            .filter_map(|k| Some((k.clone(), m.get(k)?.clone())));
        assert!(
            many(t, v, &keys).await == want.collect::<Vec<_>>(),
            "keys together differ"
        );
    }
    if let Some(v) = view {
        // Of ten keys each, or of one.
        let digits = 2 + rng.below(2) as usize;
        let mut starts: Vec<_> = (0..rng.below(12))
            .map(|_| key(&format!("{:03}", rng.below(80))[..digits]))
            .collect();
        starts.sort();
        starts.dedup();
        let want = m
            .iter()
            .filter(|(k, _)| starts.iter().any(|s| k.starts_with(s)));
        let want: Vec<_> = want.map(|(k, v)| (k.clone(), v.clone())).collect();
        let (got, _) = together(t, v, &starts).await;
        assert!(got == want, "ranges together differ");
    }
    let (from, to) = (pick(rng), pick(rng));
    let to = if rng.chance(0.3) { key("~") } else { to };
    let got = scan(t, view, &from, &to).await;
    assert!(got == part(m, &from, &to), "a scan differs");
}

/// Random transactions, folds, compactions, restarts and snapshots held over them.
fn history(seed: u64) {
    run(async {
        let mut rng = Entropy::new(seed);
        let mut cell = Cell::default();
        let mut small = small();
        // Every deleted row is one that later scans go around, or as many as in earnest.
        small.txn.dead_rows_noted = [1, 3, 64][seed as usize % 3];
        let mut s = cell.open(small.clone());
        let mut now = Model::new();
        let mut held: Vec<(Txn, View, Model)> = Vec::new();
        for _ in 0..150 {
            match rng.below(12) {
                0 => {
                    held.clear();
                    drop(s);
                    cell.disk.crash(&mut rng);
                    s = cell.open(small.clone());
                }
                1 | 2 => s.maintain().await.unwrap(),
                3 => fold(&cell, &s).await,
                4 if held.len() < 3 => {
                    let mut o = BeginOptions::new(RepeatableRead);
                    o.read_only = rng.chance(0.5);
                    let t = s.begin(o, Limits::default()).unwrap();
                    let v = t.view().unwrap();
                    held.push((t, v, now.clone()));
                }
                5 if !held.is_empty() => {
                    held.remove(rng.below(held.len() as u64) as usize);
                }
                _ => {
                    let t = begin(&s, ReadCommitted);
                    let (view, mut m) = (t.view().unwrap(), now.clone());
                    for _ in 0..1 + rng.below(8) {
                        let k = key(&format!("{:03}", rng.below(80)));
                        let v = vec![rng.below(256) as u8; rng.below(120) as usize];
                        match rng.below(5) {
                            4 => {
                                let there = t.refer(view, &k, None).await.unwrap();
                                assert_eq!(there, m.contains_key(&k));
                                let mut ops = RowOps::default();
                                ops.push(RowOp::There(&k));
                                let (done, r) = t.run_rows(view, &ops, 0).await;
                                assert_eq!((done == 1, r), (there, Ok(())));
                            }
                            0 => {
                                t.write(&k, None).unwrap();
                                m.remove(&k);
                            }
                            1 => {
                                let did = t.insert_unique(&k, &v).await.unwrap();
                                let was = m.contains_key(&k);
                                assert_eq!(did == Insert::Exists, was);
                                m.entry(k).or_insert(v);
                            }
                            _ => {
                                t.write(&k, Some(&v)).unwrap();
                                m.insert(k, v);
                            }
                        }
                    }
                    check(&t, None, &m, &mut rng).await;
                    check(&t, Some(t.view().unwrap()), &m, &mut rng).await;
                    // What it saw before it wrote.
                    check(&t, Some(view), &now, &mut rng).await;
                    if rng.chance(0.8) {
                        t.commit().await.unwrap();
                        now = m;
                    }
                }
            }
            for (t, v, m) in &held {
                check(t, Some(*v), m, &mut rng).await;
            }
        }
        let [_, puts, _, lists] = cell.served();
        assert!(puts > 10, "only {puts} PUTs: nothing was folded");
        assert_eq!(lists, 0);
    });
}

#[test]
fn a_history_reads_the_same_from_memory_and_files_0() {
    (0..15).for_each(history);
}

#[test]
fn a_history_reads_the_same_from_memory_and_files_1() {
    (15..30).for_each(history);
}

#[test]
fn versions_and_unique_inserts_look_below_memory() {
    run(async {
        let mut cell = Cell::default();
        let s = cell.open(small());
        put(&s, &[("a", Some("1")), ("b", Some("1"))]).await;
        put(&s, &[("b", None)]).await;
        let t = begin(&s, RepeatableRead);
        let before = t.view().unwrap();
        let old = t.newest_version(&key("a")).await.unwrap();
        assert!(old > Timestamp::ZERO);
        t.rollback();
        fold(&cell, &s).await;
        let t = begin(&s, RepeatableRead);
        let v = t.view().unwrap();
        assert!(v.ts() > before.ts());
        assert_eq!(t.newest_version(&key("a")).await, Ok(old));
        assert_eq!(t.version_at(v, &key("a")).await, Ok(old));
        assert!(t.newest_version(&key("b")).await.unwrap() > old, "a delete");
        assert_eq!(t.newest_version(&key("c")).await, Ok(Timestamp::ZERO));
        assert_eq!(t.insert_unique(&key("a"), b"2").await, Ok(Insert::Exists));
        for (k, there) in [("a", true), ("b", false), ("c", false)] {
            assert_eq!(t.refer(v, &key(k), None).await, Ok(there), "{k}");
        }
        for k in ["b", "c"] {
            let did = t.insert_unique(&key(k), b"2").await;
            assert_eq!(did, Ok(Insert::Inserted), "{k}");
        }
        assert_eq!(t.insert_unique(&key("c"), b"3").await, Ok(Insert::Exists));
        t.commit().await.unwrap();
        // The second of two that found the key free waits for the first, and looks again.
        let [one, two] = [(); 2].map(|()| begin(&s, ReadCommitted));
        assert_eq!(
            one.insert_unique(&key("d"), b"1").await,
            Ok(Insert::Inserted)
        );
        let (key_d, waiting) = (key("d"), async { one.commit().await.unwrap() });
        let (did, _) = tokio::join!(two.insert_unique(&key_d, b"2"), waiting);
        assert_eq!(did, Ok(Insert::Exists));
    });
}

/// Two SERIALIZABLE transactions each read what the other writes, from files: one must fail.
#[test]
fn write_skew_over_files_fails_as_it_does_in_memory() {
    run(async {
        for by in ["key", "keys", "scan", "ranges"] {
            let mut cell = Cell::default();
            let s = cell.open(small());
            put(&s, &[("a", Some("1")), ("b", Some("1"))]).await;
            fold(&cell, &s).await;
            let sees = async |t: &Txn, k: &str| {
                let v = t.view().unwrap();
                let to = key(&format!("{k}~"));
                let rows = match by {
                    "scan" => scan(t, Some(v), &key(k), &to).await.len(),
                    "ranges" => together(t, v, &[key(k), key("c")]).await.0.len(),
                    "keys" => many(t, v, &[key(k), to]).await.len(),
                    _ => usize::from(get(t, v, &key(k)).await.is_some()),
                };
                assert_eq!(rows, 1);
            };
            let [t, u] = [(); 2].map(|()| begin(&s, Serializable));
            sees(&t, "a").await;
            sees(&u, "b").await;
            t.write(&key("b"), Some(b"2")).unwrap();
            t.commit().await.unwrap();
            // The version it does not see stays in memory for it, folded or not.
            fold(&cell, &s).await;
            let failed = StoreError::Txn(TxnError::SerializationFailure);
            let wrote = u.write(&key("a"), Some(b"2"));
            let ended = match wrote {
                Ok(()) => u.commit().await.map(|_| ()),
                e => e,
            };
            assert_eq!(ended, Err(failed), "by {by}");
        }
    });
}

/// AC-259: an answer ends once its rows are many bytes, whether they lie in memory or in files,
/// reads no more blocks than a small cache has room for, and holds pages only until it rests.
#[test]
fn many_long_rows_come_in_several_answers() {
    run(async {
        for (len, some, cache) in [(60_000, 35, 32 << 20), (1_000_000, 3, 8 << 20)] {
            let mut cell = Cell::default();
            cell.cache_bytes = cache;
            let s = cell.open(Settings::default());
            let row = |i: u32| (key(&format!("{i:03}")), vec![i as u8; len]);
            let (keys, rows): (Vec<_>, Vec<_>) = (0..64).map(|i| (row(i).0, row(i))).unzip();
            for (k, v) in &rows {
                let t = begin(&s, ReadCommitted);
                t.write(k, Some(v)).unwrap();
                t.commit().await.unwrap();
            }
            for in_files in [false, true] {
                if in_files {
                    fold(&cell, &s).await;
                }
                let t = begin(&s, ReadCommitted);
                let v = t.view().unwrap();
                assert!(many(&t, v, &keys).await == rows, "{len}, {in_files}");
                // No answer has more than 64 KiB of rows: a range of more is a scan's.
                let alone = if len > 64 << 10 { 64 } else { 0 };
                let starts: Vec<_> = (0..8).map(|i| key(&format!("0{i}"))).collect();
                assert!(together(&t, v, &starts).await == (rows.clone(), 7), "{len}");
                assert!(
                    together(&t, v, &keys).await == (rows.clone(), alone),
                    "{len}"
                );
                let asked: Vec<&[u8]> = keys.iter().map(Vec::as_slice).collect();
                let mut chunk = Chunk::new();
                let read = t.read_many(v, &asked, &mut chunk).await.unwrap();
                // Of files, as many blocks as are read at once.
                let some = if in_files && len > 60_000 { 2 } else { some };
                assert_eq!((read, chunk.len()), (some, some), "{len}, {in_files}");
                let whole = chunk.held();
                assert_eq!(whole > some * (len + 30_000), in_files, "{whole}");
                chunk.pause();
                assert!(chunk.held() < some * (len + 1_000));
                let last = some - 1;
                assert_eq!(chunk.row(last), (&keys[last][..], &rows[last].1[..]));
                assert_eq!(t.read_many(v, &[], &mut chunk).await, Ok(0));
                assert_eq!((chunk.len(), chunk.held()), (0, 0));
            }
        }
    });
}

#[test]
fn an_idle_store_makes_no_request_and_a_fold_two_puts() {
    run(async {
        let mut cell = Cell::default();
        cell.fold.policy.l0_merge_files = 20;
        let s = cell.open(small());
        s.maintain().await.unwrap();
        assert_eq!(cell.served(), [0; 4], "nothing was ever written");
        cell.clock.jump(Duration::from_secs(61 * 60));
        s.maintain().await.unwrap();
        assert_eq!(cell.served(), [0; 4], "and there is nothing to look for");
        put(&s, &[("a", Some("1"))]).await;
        s.maintain().await.unwrap();
        cell.clock.jump(Duration::from_secs(14 * 60));
        s.maintain().await.unwrap();
        assert_eq!(cell.served(), [0; 4], "it is neither large nor old");
        fold(&cell, &s).await;
        assert_eq!(cell.served(), [1, 2, 0, 0], "the manifest looked for once");
        for _ in 0..3 {
            fold(&cell, &s).await;
        }
        assert_eq!(cell.served(), [1, 2, 0, 0], "nothing new");
        put(&s, &[("a", Some("2"))]).await;
        fold(&cell, &s).await;
        assert_eq!(cell.served(), [1, 4, 0, 0]);
        // A restart folds nothing again: the log says what the files hold.
        drop(s);
        let s = cell.open(small());
        s.maintain().await.unwrap();
        assert_eq!(cell.served(), [1, 4, 0, 0]);
        let t = begin(&s, ReadCommitted);
        let v = t.view().unwrap();
        assert_eq!(get(&t, v, &key("a")).await.unwrap(), b"2");
    });
}

#[test]
fn a_full_memory_fails_commits_until_it_is_folded() {
    run(async {
        let mut cell = Cell::default();
        let mut settings = small();
        settings.txn.memtable_max_bytes = 8 << 10;
        settings.txn.fold_bytes = usize::MAX;
        let s = cell.open(settings);
        let big = "x".repeat(1000);
        let write = async |n: u32| {
            let t = begin(&s, ReadCommitted);
            t.write(&key(&n.to_string()), Some(big.as_bytes())).unwrap();
            t.commit().await
        };
        let mut n = 0;
        let full = loop {
            match write(n).await {
                Ok(_) => n += 1,
                Err(e) => break e,
            }
        };
        assert_eq!(full.sqlstate(), "53200");
        assert!((6..12).contains(&n), "{n} rows");
        // Reads go on, and a commit without writes.
        let t = begin(&s, ReadCommitted);
        let v = t.view().unwrap();
        assert!(get(&t, v, &key("0")).await.is_some());
        t.commit().await.unwrap();
        // A snapshot that looks for newer versions keeps them in memory; one that only reads
        // does not.
        let held = begin(&s, RepeatableRead);
        held.view().unwrap();
        write(n).await.unwrap_err();
        s.maintain().await.unwrap();
        assert!(
            s.memory_bytes().unwrap() < 1 << 10,
            "its snapshot is newest"
        );
        while write(n).await.is_ok() {
            n += 1;
        }
        s.maintain().await.unwrap();
        assert!(write(n).await.is_err(), "held by the snapshot");
        held.rollback();
        s.tick().unwrap();
        write(n).await.unwrap();
        let mut only_reads = BeginOptions::new(RepeatableRead);
        only_reads.read_only = true;
        let reader = s.begin(only_reads, Limits::default()).unwrap();
        let v = reader.view().unwrap();
        let seen = scan(&reader, Some(v), &key(""), &key("~")).await;
        while write(n).await.is_ok() {
            n += 1;
        }
        s.maintain().await.unwrap();
        write(n).await.unwrap();
        assert!(scan(&reader, Some(v), &key(""), &key("~")).await == seen);
        let locked = reader.lock_current(v, &key("0"), LockMode::Update).await;
        assert_eq!(locked.unwrap_err().sqlstate(), "25006");
    });
}

#[test]
fn rows_over_the_files_limits_are_refused() {
    run(async {
        let mut cell = Cell::default();
        let s = cell.open(small());
        let (long, big) = (vec![0; (8 << 10) + 1], vec![0; (1 << 20) + 1]);
        let long = [&DB.to_be_bytes(), &long[8..]].concat();
        for (k, v, ok) in [
            (&long[..long.len() - 1], &big[1..], true),
            (&long[..], &b"v"[..], false),
            (&long[..20], &big[..], false),
        ] {
            let t = begin(&s, ReadCommitted);
            let w = t.write(k, Some(v)).map_err(StoreError::sqlstate);
            assert_eq!(w, if ok { Ok(()) } else { Err("54000") });
            t.commit().await.unwrap();
        }
        fold(&cell, &s).await;
        let t = begin(&s, ReadCommitted);
        let v = t.view().unwrap();
        assert_eq!(
            get(&t, v, &long[..long.len() - 1]).await.unwrap().len(),
            1 << 20
        );
    });
}

/// Memory holds a newer version of every key: a scan passes them without a row of its own, some
/// at a time, and takes all of them from the files.
#[test]
fn a_scan_below_many_newer_versions_reads_the_files() {
    run(async {
        let mut cell = Cell::default();
        cell.fold.flush.block_size = 32 << 10;
        let s = cell.open(Settings::default());
        let rows = 2 * pscale_bucket::CHUNK_PASSED as u32 + 100;
        let write = async |from: u32, v: &[u8]| {
            let t = begin(&s, ReadCommitted);
            for i in from..from + rows {
                t.write(&key(&format!("{i:06}")), Some(v)).unwrap();
            }
            t.commit().await.unwrap();
        };
        write(0, b"1").await;
        fold(&cell, &s).await;
        let t = begin(&s, RepeatableRead);
        let v = t.view().unwrap();
        write(rows / 2, b"2").await;
        let seen = scan(&t, Some(v), &key(""), &key("~")).await;
        assert_eq!(seen.len(), rows as usize);
        assert!(seen.iter().all(|(_, v)| v == b"1"));
        let from = key(&format!("{rows:06}"));
        assert!(scan(&t, Some(v), &from, &key("~")).await.is_empty());
    });
}
