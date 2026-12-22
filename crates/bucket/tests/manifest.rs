//! The manifest's record and its conditional write (AC-123).

mod common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use common::*;
use futures_util::future::BoxFuture;
use pollster::block_on;
use proptest::prelude::*;
use pscale_blob::Version;
use pscale_bucket::manifest::{
    Fence, Fold, Loaded, MAX_BYTES, MAX_FOLDS, MAX_RETIRED, Manifest, ManifestError, Manifests,
    Retired, Written,
};
use pscale_bucket::store::{ManifestStore, ObjectManifests, StoreError, Swap, manifest_key};
use pscale_sst::KeyRange;
use pscale_sst::manifest::MAX_SET_BYTES;

const ME: Fence = Fence { epoch: 2, term: 5 };

/// What the store does to the next write.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fate {
    Fine,
    /// Takes effect, the answer lost.
    LostAfter,
    /// Does not take effect, the answer lost.
    LostBefore,
    /// The answer is lost, and it takes effect only once the next call ends.
    Late,
    /// Certain failure.
    Error,
}

#[derive(Default)]
struct Inner {
    now: Option<(Bytes, u64)>,
    versions: u64,
    fates: VecDeque<Fate>,
    /// Loads that fail.
    blind: usize,
    /// Written by someone else right after our next write.
    after: Option<Bytes>,
    calls: usize,
    late: Option<(Option<Version>, Bytes)>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Inner>>);

impl Fake {
    fn with<T>(&self, f: impl FnOnce(&mut Inner) -> T) -> T {
        f(&mut self.0.lock().unwrap())
    }
    fn put(i: &mut Inner, b: Bytes) -> Version {
        i.versions += 1;
        i.now = Some((b, i.versions));
        Version::new(&i.versions.to_string())
    }
    /// The late write reaches the store, if there is one.
    fn land(i: &mut Inner) {
        if let Some((expect, b)) = i.late.take()
            && i.now.as_ref().map(|(_, v)| Version::new(&v.to_string())) == expect
        {
            Self::put(i, b);
        }
    }
}

fn down() -> StoreError {
    StoreError(Arc::new(std::io::Error::other("down")))
}

type Stored = Option<(Bytes, Version)>;

impl ManifestStore for Fake {
    fn load(&self, _: u64) -> BoxFuture<'_, Result<Stored, StoreError>> {
        let got = self.with(|i| {
            i.calls += 1;
            if i.blind > 0 {
                i.blind -= 1;
                return Err(down());
            }
            let v = i.now.clone();
            Self::land(i);
            Ok(v.map(|(b, v)| (b, Version::new(&v.to_string()))))
        });
        Box::pin(async { got })
    }
    fn swap(
        &self,
        _: u64,
        expect: Option<Version>,
        bytes: Bytes,
    ) -> BoxFuture<'_, Result<Swap, StoreError>> {
        let got = self.with(|i| {
            i.calls += 1;
            let fate = i.fates.pop_front().unwrap_or(Fate::Fine);
            let there = i.now.as_ref().map(|(_, v)| Version::new(&v.to_string()));
            match fate {
                Fate::Error => return Err(down()),
                Fate::LostBefore => return Ok(Swap::Unknown),
                Fate::Late => {
                    i.late = Some((expect, bytes));
                    return Ok(Swap::Unknown);
                }
                _ if there != expect => return Ok(Swap::Refused),
                _ => {}
            }
            let v = Self::put(i, bytes);
            if let Some(b) = i.after.take() {
                Self::put(i, b);
            }
            Ok(match fate {
                Fate::LostAfter => Swap::Unknown,
                _ => Swap::Done(v),
            })
        });
        Box::pin(async { got })
    }
}

fn client(store: &Fake, writer: u64) -> Manifests {
    let keys = Arc::new(TestKeys::new());
    Manifests::new(Arc::new(store.clone()), keys, mac(), BUCKET, writer, 100)
}

fn fold(freeze_index: u64) -> Fold {
    Fold {
        freeze_index,
        id: u128::from(freeze_index) << 80,
        digest: [freeze_index as u8; 32],
    }
}

fn full() -> Manifest {
    let mut w = World::new(4096);
    let row = |t| vec![(key(1, 1, 1), t, Some(vec![t as u8; 9]))];
    w.file(1, &row(1), &KeyRange::all());
    w.file(0, &row(2), &KeyRange::new(&key(1, 1, 0), &key(1, 1, 9)));
    let mut m = w.manifest;
    (m.owner_group, m.freeze_index, m.gc_horizon) = (4, 9, 1);
    m.retire(1 << 90, 33);
    m.retire(1 << 90, 44);
    m.folds = vec![fold(8), fold(9)];
    m
}

fn committed(w: Result<Written, ManifestError>) -> Loaded {
    match w {
        Ok(Written::Committed(l)) => l,
        other => panic!("{other:?}"),
    }
}

/// The store after `m` was written over nothing under `f`, and the bytes there.
fn seeded(f: Fence, m: Manifest) -> (Fake, Loaded, Bytes) {
    let store = Fake::default();
    let l = committed(block_on(client(&store, 8).write(None, m, f)));
    let bytes = store.with(|i| i.now.clone().unwrap().0);
    (store, l, bytes)
}

#[test]
fn a_manifest_reads_back_as_written_and_names_a_retired_object_once() {
    let (store, l, _) = seeded(ME, full());
    let mut want = full();
    (want.fence, want.seq) = (ME, 1);
    assert_eq!(*l.manifest, want);
    assert_eq!(want.retired.len(), 1);
    let back = block_on(client(&store, 2).load(ME)).unwrap().unwrap();
    assert_eq!(*back.manifest, want);
    let none = block_on(client(&Fake::default(), 1).load(ME)).unwrap();
    assert!(none.is_none());
}

#[test]
fn damage_and_another_buckets_manifest_are_refused() {
    let (store, _, bytes) = seeded(ME, full());
    for i in (0..bytes.len()).step_by(7).chain([bytes.len() - 1]) {
        let mut bad = bytes.to_vec();
        bad[i] ^= 0x10;
        store.with(|s| s.now = Some((bad.into(), 1)));
        let e = block_on(client(&store, 1).load(ME)).unwrap_err();
        assert!(matches!(e, ManifestError::Integrity), "byte {i}: {e}");
    }
    for short in [0, 5, 31, 32, 40, bytes.len() - 1] {
        store.with(|s| s.now = Some((bytes.slice(..short), 1)));
        assert!(block_on(client(&store, 1).load(ME)).is_err());
    }
    store.with(|s| s.now = Some((bytes.clone(), 1)));
    let keys = Arc::new(TestKeys::new());
    let mut other = Manifests::new(Arc::new(store), keys, mac(), BUCKET + 1, 1, 1);
    let e = block_on(other.load(ME)).unwrap_err();
    assert!(matches!(e, ManifestError::Integrity));
}

#[test]
fn an_older_manifest_than_one_seen_is_refused() {
    let (store, l, old) = seeded(ME, full());
    let mut c = client(&store, 1);
    committed(block_on(c.write(Some(&l), full(), ME)));
    let newer = store.with(|i| i.now.clone().unwrap().0);
    store.with(|i| i.now = Some((old, 9)));
    let e = block_on(c.load(ME)).unwrap_err();
    assert!(matches!(e, ManifestError::Regressed));
    store.with(|i| i.now = None);
    let e = block_on(c.load(ME)).unwrap_err();
    assert!(matches!(e, ManifestError::Regressed));
    let calls = store.with(|i| i.calls);
    let e = block_on(c.write(None, full(), ME)).unwrap_err();
    assert!(matches!(e, ManifestError::Regressed));
    assert_eq!(store.with(|i| i.calls), calls);
    store.with(|i| i.now = Some((newer, 9)));
    assert_eq!(block_on(c.load(ME)).unwrap().unwrap().manifest.seq, 2);
}

/// The epoch counts before the sequence number: an earlier owner's manifest is old however often
/// it was written.
#[test]
fn an_earlier_epochs_manifest_is_refused_whatever_its_seq() {
    let old = Fence { epoch: 1, term: 9 };
    let (store, mut l, _) = seeded(old, full());
    let new = committed(block_on(client(&store, 1).write(Some(&l), full(), ME)));
    let (epoch_2, _) = store.with(|i| i.now.clone().unwrap());
    let (early, first, _) = seeded(old, full());
    l = first;
    for _ in 0..5 {
        l = committed(block_on(client(&early, 2).write(Some(&l), full(), old)));
    }
    assert!(l.manifest.seq > new.manifest.seq);
    let long = early.with(|i| i.now.clone().unwrap().0);
    let mut c = client(&store, 3);
    store.with(|i| i.now = Some((epoch_2, 1)));
    assert!(block_on(c.load(ME)).unwrap().is_some());
    store.with(|i| i.now = Some((long, 2)));
    let e = block_on(c.load(ME)).unwrap_err();
    assert!(matches!(e, ManifestError::Regressed), "{e}");
}

#[test]
fn neither_reads_nor_writes_an_oversized_manifest() {
    let w = World::new(4096);
    let store = Arc::new(ObjectManifests::new(w.blob.clone()));
    let mut c = Manifests::new(store.clone(), w.keys.clone(), mac(), BUCKET, 1, 1);
    for n in [0, MAX_BYTES + 1, 2 * MAX_BYTES] {
        w.store.poke(&manifest_key(BUCKET), vec![1; n].into());
        let (got, _) = w.run(store.load(BUCKET)).unwrap().unwrap();
        assert_eq!(got.len(), n.min(MAX_BYTES + 1), "takes in no more");
        let e = w.run(c.load(ME)).unwrap_err();
        assert!(matches!(e, ManifestError::Integrity), "{e}");
    }
    let mut most = full();
    let more = (0..).map(|i| Retired { id: i, at: 1 });
    most.retired = more.clone().take(MAX_RETIRED).collect();
    most.folds = (0..MAX_FOLDS as u64).map(fold).collect();
    let fake = Fake::default();
    let l = committed(block_on(client(&fake, 1).write(None, most.clone(), ME)));
    assert!(block_on(client(&fake, 2).load(ME)).unwrap().is_some());
    // Beside full lists a full SST set fits, and little more.
    let bytes = |m| seeded(ME, m).2.len();
    let none = Manifest {
        retired: Vec::new(),
        folds: Vec::new(),
        ..most.clone()
    };
    let lists = bytes(most.clone()) - bytes(none);
    let beside = MAX_BYTES - lists - MAX_SET_BYTES;
    assert!((1_024..=8_192).contains(&beside), "{beside}");
    let calls = fake.with(|i| i.calls);
    let mut folds = most.clone();
    folds.folds.push(fold(1_000));
    most.retired = more.take(MAX_RETIRED + 1).collect();
    for m in [most, folds] {
        let e = block_on(client(&fake, 1).write(Some(&l), m, ME)).unwrap_err();
        assert!(matches!(e, ManifestError::TooLarge), "{e}");
    }
    assert_eq!(fake.with(|i| i.calls), calls, "refused before any request");
}

#[test]
fn a_lower_epoch_or_term_neither_takes_nor_writes_it() {
    let (store, l, _) = seeded(ME, full());
    for low in [Fence { epoch: 2, term: 4 }, Fence { epoch: 1, term: 9 }] {
        let mut c = client(&store, 3);
        let calls = store.with(|i| i.calls);
        let e = block_on(c.write(Some(&l), full(), low)).unwrap_err();
        assert!(matches!(e, ManifestError::Fenced(f) if f == ME), "{e}");
        assert_eq!(store.with(|i| i.calls), calls, "refused before any request");
        assert!(matches!(
            block_on(c.load(low)),
            Err(ManifestError::Fenced(_))
        ));
        // Nor does it learn a rival's manifest by losing to it.
        let e = block_on(client(&store, 4).write(None, full(), low)).unwrap_err();
        assert!(matches!(e, ManifestError::Fenced(_)));
    }
    // A new owner's group may be at a lower term.
    let high = Fence { epoch: 3, term: 1 };
    assert!(block_on(client(&store, 3).load(high)).unwrap().is_some());
}

#[test]
fn an_edit_never_names_a_retired_object() {
    let (store, l, _) = seeded(ME, full());
    let mut c = client(&store, 1);
    let mut next = (*l.manifest).clone();
    let id = next.set.ssts[0].id;
    next.retire(id, 1);
    let e = block_on(c.write(Some(&l), next.clone(), ME)).unwrap_err();
    assert!(matches!(e, ManifestError::Retired(i) if i == id));
    next.set.ssts.remove(0);
    let l = committed(block_on(c.write(Some(&l), next.clone(), ME)));
    // Put back by a job that did not know, with the list emptied.
    let mut stale = full();
    stale.retired.clear();
    let e = block_on(c.write(Some(&l), stale, ME)).unwrap_err();
    assert!(matches!(e, ManifestError::Retired(i) if i == id));
}

#[test]
fn a_lost_race_returns_the_winner() {
    let (store, l, _) = seeded(ME, full());
    let mut rival = full();
    rival.freeze_index = 50;
    committed(block_on(client(&store, 2).write(Some(&l), rival, ME)));
    match block_on(client(&store, 1).write(Some(&l), full(), ME)) {
        Ok(Written::Lost(w)) => assert_eq!(w.manifest.freeze_index, 50),
        other => panic!("{other:?}"),
    }
    match block_on(client(&store, 1).write(None, full(), ME)) {
        Ok(Written::Lost(w)) => assert_eq!(w.manifest.seq, 2),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_certain_failure_is_reported_as_nothing_written() {
    let (store, l, _) = seeded(ME, full());
    let mut c = client(&store, 1);
    store.with(|i| i.fates = [Fate::Error].into());
    let e = block_on(c.write(Some(&l), full(), ME)).unwrap_err();
    assert!(matches!(e, ManifestError::Store(_)), "{e}");
    // Refused, and then the winner cannot be read.
    let mut rival = full();
    rival.freeze_index = 50;
    let won = committed(block_on(client(&store, 2).write(Some(&l), rival, ME)));
    store.with(|i| i.blind = 1);
    let e = block_on(c.write(Some(&l), full(), ME)).unwrap_err();
    assert!(matches!(e, ManifestError::Store(_)), "{e}");
    let l = won;
    // After an unknown outcome no failure is certain.
    store.with(|i| i.fates = [Fate::LostBefore, Fate::Error].into());
    let e = block_on(c.write(Some(&l), full(), ME)).unwrap_err();
    assert!(matches!(e, ManifestError::Ambiguous), "{e}");
    store.with(|i| (i.fates, i.blind) = ([Fate::LostAfter].into(), 1));
    let e = block_on(c.write(Some(&l), full(), ME)).unwrap_err();
    assert!(matches!(e, ManifestError::Ambiguous), "{e}");
    // So too when what is there cannot be read, whatever the reason.
    store.with(|i| {
        i.fates = [Fate::LostAfter].into();
        i.after = Some(Bytes::from_static(b"damaged"));
    });
    let l = block_on(c.load(ME)).unwrap();
    let e = block_on(c.write(l.as_ref(), full(), ME)).unwrap_err();
    assert!(matches!(e, ManifestError::Ambiguous), "{e}");
    let (store, _, _) = seeded(ME, full());
    let mut c = client(&store, 1);
    store.with(|i| i.fates = vec![Fate::LostBefore; 9].into());
    let l = block_on(c.load(ME)).unwrap();
    let e = block_on(c.write(l.as_ref(), full(), ME)).unwrap_err();
    assert!(matches!(e, ManifestError::Ambiguous), "{e}");
}

fn fate() -> impl Strategy<Value = Fate> {
    prop_oneof![
        Just(Fate::Fine),
        Just(Fate::LostAfter),
        Just(Fate::LostBefore),
        Just(Fate::Late)
    ]
}

proptest! {
    /// Whatever answers are lost and whoever writes next, `Committed` is said only of a write
    /// that took effect and `Lost` only of one that did not.
    #[test]
    fn an_outcome_is_never_told_wrong(
        first in any::<bool>(), rival in 0u8..3, later in any::<bool>(),
        fates in proptest::collection::vec(fate(), 0..4),
    ) {
        let (store, l, seed) = seeded(ME, full());
        let base = (!first).then_some(l);
        if first {
            store.with(|i| i.now = None);
        }
        // A rival's write over ours (it read ours), or before ours (over the same base).
        let theirs = Fence { term: ME.term + u64::from(later), ..ME };
        let mark = 1_000 + u64::from(rival);
        let make = |seq_after: u64| {
            let s = Fake::default();
            s.with(|i| i.now = Some((seed.clone(), 1)));
            let mut c = client(&s, 9);
            let mut l = block_on(c.load(theirs)).unwrap();
            for _ in 0..seq_after {
                let mut m = full();
                m.freeze_index = mark;
                l = Some(committed(block_on(c.write(l.as_ref(), m, theirs))));
            }
            s.with(|i| i.now.clone().unwrap().0)
        };
        let ours_seq = if first { 1 } else { 2 };
        match rival {
            1 => {
                let b = make(ours_seq);
                store.with(|i| i.after = Some(b));
            }
            2 if !first => {
                let b = make(1);
                store.with(|i| { Fake::put(i, b); });
            }
            _ => {}
        }
        store.with(|i| i.fates = fates.into());
        let landed_before = store.with(|i| i.versions);
        let mut mine = full();
        mine.freeze_index = 7;
        let got = block_on(client(&store, 1).write(base.as_ref(), mine, ME));
        // Ours landed if the store took a write beyond the rival's.
        store.with(Fake::land);
        let landed = store.with(|i| i.versions) > landed_before;
        match got {
            Ok(Written::Committed(l)) => {
                prop_assert!(landed);
                prop_assert_eq!(l.manifest.freeze_index, 7);
            }
            Ok(Written::Lost(l)) => {
                prop_assert!(!landed);
                prop_assert_eq!(l.manifest.freeze_index, mark);
            }
            Ok(Written::Overtaken(l)) => {
                prop_assert_eq!(l.manifest.freeze_index, mark);
                prop_assert_eq!(rival, 1);
            }
            Err(ManifestError::Ambiguous) => {}
            Err(ManifestError::Fenced(f)) => {
                prop_assert!(later && rival > 0);
                prop_assert_eq!(f, theirs);
            }
            Err(e) => prop_assert!(false, "{}", e),
        }
    }
}

/// Over the object store: the derived key, one GET a load, one PUT a write, a refused write.
#[test]
fn manifests_are_one_object_each() {
    let w = World::new(4096);
    let store = Arc::new(ObjectManifests::new(w.blob.clone()));
    let mut c = Manifests::new(store.clone(), w.keys.clone(), mac(), BUCKET, 1, 1);
    assert!(w.run(c.load(ME)).unwrap().is_none());
    let l = committed(w.run(c.write(None, full(), ME)));
    let l2 = committed(w.run(c.write(Some(&l), full(), ME)));
    assert!(w.store.peek(&manifest_key(BUCKET)).is_some());
    let served = |op| w.store.served(op);
    assert_eq!((w.gets(), served(pscale_blob::Op::Put)), (1, 2));
    assert_eq!(served(pscale_blob::Op::List), 0);
    match w.run(c.write(Some(&l), full(), ME)) {
        Ok(Written::Lost(there)) => assert_eq!(there.manifest, l2.manifest),
        other => panic!("{other:?}"),
    }
    // A store that loses answers: the write settles by reading back.
    let mut f = pscale_blob::Faults::NONE;
    f.lost_response = 0.5;
    w.store.set_faults(f.clone());
    let mut at = l2;
    for _ in 0..30 {
        match w.run(c.write(Some(&at), full(), ME)) {
            Ok(Written::Committed(l)) => at = l,
            Ok(other) => panic!("{other:?}"),
            Err(ManifestError::Ambiguous | ManifestError::Store(_)) => {
                w.store.set_faults(pscale_blob::Faults::NONE);
                at = w.run(c.load(ME)).unwrap().unwrap();
                w.store.set_faults(f.clone());
            }
            Err(e) => panic!("{e}"),
        }
    }
    assert!(at.manifest.seq > 2);
}
