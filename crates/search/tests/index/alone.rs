//! One index of one instance: what it asks the store for, what a revoke, a full budget and a panic
//! do to it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use lucene_mvcc::{Change, KeyRange};
use pscale_blob::{Op, Timer, block_on};
use pscale_search::index::Build;
use pscale_search::{
    Definition, Files, IndexError, IndexSet, Memory, PackRef, PackWriter, Refused, Room,
    SearchIndex,
};

use crate::rows::{Row, change, definition, key};
use crate::world::{Changes, INDEXES, World};

const KEY: (u64, u64) = INDEXES[0];

/// An index with a set of its own, on the first instance of a [`World`].
struct Alone {
    w: World,
    set: IndexSet,
    index: SearchIndex,
    memory: Memory,
    ts: u64,
    packs: u32,
    /// The commits since the last fold.
    log: Vec<(u64, Changes)>,
}

impl Alone {
    fn new(definition: &Definition, limit: usize) -> Self {
        let w = World::new(3);
        let mut set = IndexSet::new(7, 0);
        let build = set.create(KEY, b"1", 0, 0).unwrap();
        set.complete(KEY, build, vec![]).unwrap();
        let memory = Memory::new(limit);
        let index = open(&w, definition, &set, &memory).unwrap();
        index.caught_up();
        Alone {
            w,
            set,
            index,
            memory,
            ts: 0,
            packs: 0,
            log: Vec::new(),
        }
    }

    fn room(&self) -> Room {
        Room::new(&self.w.instances[0].cache, KEY.0, &self.memory)
    }

    /// Commits rows with these keys; every fifth is a delete.
    fn commit(&mut self, keys: std::ops::Range<u64>) -> Result<(), IndexError> {
        self.ts += 1;
        let rng = &mut self.w.rng;
        let row = |k: u64| (k, (!k.is_multiple_of(5)).then(|| Row::random(rng)));
        self.log.push((self.ts, keys.map(row).collect()));
        self.apply(self.log.len() - 1)
    }

    fn apply(&self, at: usize) -> Result<(), IndexError> {
        let (ts, rows) = &self.log[at];
        let changes: Vec<Change> = rows.iter().map(change).collect();
        self.index.apply(*ts, changes)
    }

    /// Seals what was committed, and puts it in the set.
    fn fold(&mut self) -> Result<(), IndexError> {
        let to = self.set.position() + 1;
        self.index.freeze(to)?;
        self.index.seal(to, 0)?;
        self.packs += 1;
        let mut pack = PackWriter::new(PackRef::new(7, 1, 1, self.packs), &*self.w.keys, vec![]);
        let seal = self.index.add_to(&mut pack, to)?;
        self.put(pack);
        let refused = self.set.fold(to, [(KEY, seal)].into()).unwrap();
        assert!(refused.is_empty());
        self.log.clear();
        self.follow()
    }

    fn put(&self, pack: PackWriter<'_>) {
        let blob = self.w.instances[0].cache.blob();
        if let Some(pack) = pack.finish() {
            block_on(&self.w.time, pack.put(blob)).unwrap();
        }
    }

    fn follow(&self) -> Result<(), IndexError> {
        let cache = &self.w.instances[0].cache;
        let followed = self.index.follow(cache, &*self.w.keys, &self.set);
        block_on(&self.w.time, followed)
    }

    fn merge(&mut self) -> Result<(), IndexError> {
        let n = self.index.segments(0)?.len();
        let w = &self.w;
        let sources = self.index.sources(&w.instances[0].cache, &*w.keys, 0..n);
        self.index.merge(block_on(&w.time, sources)?, 0)?;
        self.packs += 1;
        let mut pack = PackWriter::new(PackRef::new(7, 1, 1, self.packs), &*self.w.keys, vec![]);
        let merge = self.index.add_merged(&mut pack)?.unwrap();
        self.put(pack);
        self.set.merge(KEY, &merge).unwrap();
        self.follow()?;
        let mut none = PackWriter::new(PackRef::new(7, 1, 1, 0), &*self.w.keys, vec![]);
        assert!(
            self.index.add_merged(&mut none)?.is_none(),
            "the set has it"
        );
        Ok(())
    }

    fn rows(&self) -> Result<usize, IndexError> {
        self.index.search(self.ts, |s| Ok(s.len()))
    }

    fn requests(&self) -> (u64, u64, u64) {
        let of = |op| self.w.store.served(op);
        (of(Op::Get), of(Op::Put), of(Op::List))
    }

    fn reopen(&mut self, definition: &Definition) {
        self.index = open(&self.w, definition, &self.set, &self.memory).unwrap();
    }
}

fn open(
    w: &World,
    of: &Definition,
    set: &IndexSet,
    memory: &Memory,
) -> Result<SearchIndex, IndexError> {
    let cache = &w.instances[0].cache;
    let room = Room::new(cache, KEY.0, memory);
    block_on(
        &w.time,
        SearchIndex::open(cache, &*w.keys, &Files::from(&room), of, set, KEY),
    )
}

fn why<T: std::fmt::Debug>(of: Result<T, IndexError>) -> Refused {
    match of.unwrap_err() {
        IndexError::Refused(why) => why,
        e => panic!("{e:?}"),
    }
}

/// A pack gets what was sealed up to where the log is said to go, or nothing.
#[test]
fn only_what_is_sealed_is_written() {
    let mut a = Alone::new(&definition(), 1 << 30);
    a.commit(1..9).unwrap();
    let keys = Arc::clone(&a.w.keys);
    let mut pack = PackWriter::new(PackRef::new(7, 1, 1, 1), &*keys, vec![]);
    let mut add = |to| matches!(a.index.add_to(&mut pack, to), Err(IndexError::TooEarly));
    a.index.freeze(1).unwrap();
    assert!(add(1), "frozen, not sealed");
    a.index.seal(1, 0).unwrap();
    assert!(add(2), "not frozen yet");
    assert!(!add(1));
}

/// AC-5: once it is open, only packs are written, and nothing is read.
#[test]
fn an_open_index_reads_nothing_from_the_store() {
    let mut a = Alone::new(&definition(), 64 << 20);
    for _ in 0..4 {
        a.commit(0..1_000).unwrap();
        a.fold().unwrap();
    }
    assert_eq!(a.requests(), (0, 4, 0));
    // Rows in sealed segments, and again those of a log that is replayed.
    for from in (0..10_000).step_by(500) {
        let from = from % 2_000;
        a.commit(from..from + 500).unwrap();
    }
    let of = |a: &Alone| a.rows().unwrap();
    let rows = of(&a);
    a.index.maintain().unwrap();
    assert_eq!((of(&a), a.requests()), (rows, (0, 4, 0)));
    a.reopen(&definition());
    assert_eq!(a.requests(), (4, 4, 0), "a pack each");
    for at in 0..a.log.len() {
        a.apply(at).unwrap();
    }
    a.index.caught_up();
    assert_eq!(of(&a), rows);
    a.fold().unwrap();
    a.merge().unwrap();
    assert_eq!((of(&a), a.requests()), (rows, (4, 6, 0)));
    block_on(&a.w.time, a.w.time.sleep(Duration::from_secs(3_600)));
    assert_eq!((of(&a), a.requests()), (rows, (4, 6, 0)));
}

/// A merged segment is held with its rows, though none of them ended another.
#[test]
fn a_merge_counts_its_rows() {
    let mut a = Alone::new(&definition(), 64 << 20);
    for from in [1, 500] {
        a.commit(from..from + 499).unwrap();
        a.fold().unwrap();
    }
    a.merge().unwrap();
    let segment = a.set.get(KEY).unwrap().segments[0];
    let files = (128 << 10) + segment.at.region.len / 8;
    assert!(segment.heap >= files + 700 * 80, "{}", segment.heap);
}

/// AC-7: what is under way ends without a PUT, its memory with it, and nothing begins.
#[test]
fn a_revoke_ends_everything() {
    let revoke = Arc::new(AtomicBool::new(false));
    // Revokes while a segment is written.
    let hook: Arc<std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>> = Arc::default();
    let (armed, call) = (Arc::clone(&revoke), Arc::clone(&hook));
    let of = definition().with_writer(move |_| {
        if armed.swap(false, Ordering::Relaxed) {
            call.get().unwrap()();
        }
        Ok(())
    });
    let mut a = Alone::new(&of, 64 << 20);
    let (cache, keys) = (a.w.instances[0].cache.clone(), Arc::clone(&a.w.keys));
    hook.set(Box::new(move || {
        keys.revoke(KEY.0);
        cache.revoke(KEY.0);
    }))
    .ok()
    .unwrap();
    for _ in 0..3 {
        a.commit(0..300).unwrap();
        a.fold().unwrap();
    }
    let rows = a.rows().unwrap();

    type Under = fn(&mut Alone, &AtomicBool);
    let search: Under = |a, _| {
        let (cache, keys) = (&a.w.instances[0].cache, &a.w.keys);
        let found = a.index.search(a.ts, |s| {
            keys.revoke(KEY.0);
            cache.revoke(KEY.0);
            // What it holds stays readable until it ends.
            Ok(s.len())
        });
        assert_eq!(why(found), Refused::Revoked);
    };
    let seal: Under = |a, revoke| {
        a.commit(0..300).unwrap();
        revoke.store(true, Ordering::Relaxed);
        assert_eq!(why(a.fold()), Refused::Revoked);
    };
    let merge: Under = |a, revoke| {
        revoke.store(true, Ordering::Relaxed);
        assert_eq!(why(a.merge()), Refused::Revoked);
    };
    let build: Under = |a, revoke| {
        let room = a.room();
        let of = a.w.keys.clone();
        let mut build = Build::new(&room, &definition(), None).unwrap();
        let row = Row::random(&mut a.w.rng);
        build.add(1, vec![change(&(1, Some(row.clone())))]).unwrap();
        revoke.store(false, Ordering::Relaxed);
        of.revoke(KEY.0);
        a.w.instances[0].cache.revoke(KEY.0);
        let mut pack = PackWriter::new(PackRef::new(7, 1, 1, 99), &*of, vec![]);
        assert_eq!(why(build.write(&mut pack)), Refused::Revoked);
        assert!(pack.is_empty());
        assert_eq!(
            why(build.add(2, vec![change(&(2, Some(row)))])),
            Refused::Revoked
        );
    };
    for under_way in [search, seal, merge, build] {
        let puts = a.requests().1;
        under_way(&mut a, &revoke);
        a.index.revoke();
        assert_eq!(a.requests().1, puts);
        assert_eq!(a.index.state(), Err(Refused::Revoked));
        assert_eq!(why(a.rows()), Refused::Revoked);
        assert_eq!(why(a.commit(0..1)), Refused::Revoked);
        assert_eq!(why(a.index.maintain()), Refused::Revoked);
        assert_eq!(a.memory.used(), 0);

        let Alone { index, w, .. } = a;
        drop(index);
        let left = w.instances[0].cache.revoke(KEY.0);
        assert_eq!(left.pinned, 0, "every page is zeroed");
        w.keys.grant(KEY.0);
        a = Alone {
            index: open(&w, &of, &a.set, &a.memory).unwrap(),
            w,
            ..a
        };
        assert_eq!(why(a.rows()), Refused::CatchingUp);
        a.index.caught_up();
        assert_eq!(a.rows().unwrap(), rows);
    }
}

/// AC-13: a commit that does not fit stands without this instance, which goes on once there is
/// room. Another database's budget is its own.
#[test]
fn a_full_budget_stops_one_index_only() {
    let mut full = Alone::new(&definition(), 6 << 20);
    // On the same node.
    let (two, theirs) = (INDEXES[1], Memory::new(64 << 20));
    let build = full.set.create(two, b"1", 0, 0).unwrap();
    full.set.complete(two, build, vec![]).unwrap();
    let other = {
        let (w, of) = (&full.w, definition());
        let cache = &w.instances[0].cache;
        let room = Room::new(cache, two.0, &theirs);
        let files = Files::from(&room);
        let open = SearchIndex::open(cache, &*w.keys, &files, &of, &full.set, two);
        block_on(&w.time, open).unwrap()
    };
    other.caught_up();
    assert_eq!((full.index.key(), other.key()), (KEY, two));
    let refused = (0..).find_map(|n| full.commit(n * 100..n * 100 + 100).err());
    assert!(matches!(refused, Some(IndexError::Memory)), "{refused:?}");
    assert_eq!(full.index.state(), Err(Refused::Behind));
    assert_eq!(why(full.rows()), Refused::Behind);
    assert_eq!(why(full.commit(0..1)), Refused::Behind);
    assert_eq!(full.memory.used(), 0, "it let go of all of it");
    let rows: Vec<Change> = (0..100)
        .map(|k| change(&(k, Some(Row::random(&mut full.w.rng)))))
        .collect();
    other.apply(1, rows).unwrap();
    assert_eq!(other.search(1, |s| Ok(s.len())).unwrap(), 100);
    let waits = other.buffered_bytes();
    let holds = (512 << 10) + waits + waits / 2;
    assert_eq!(theirs.used(), holds, "no more than the buffers take");
    other.maintain().unwrap();
    assert_eq!(
        other.buffered_bytes(),
        waits,
        "graphs count from the commit on"
    );

    full.reopen(&definition());
    full.index.caught_up();
    full.commit(0..100).unwrap();
    assert_eq!(full.rows().unwrap(), 80);

    // Nor does it open where it does not fit, and then it reads nothing.
    full.fold().unwrap();
    full.memory = Memory::new(600 << 10);
    let gets = full.requests().0;
    let opened = open(&full.w, &definition(), &full.set, &full.memory);
    assert!(matches!(opened.err(), Some(IndexError::Memory)));
    assert_eq!((full.requests().0, full.memory.used()), (gets, 0));
}

/// A set of before the last that it followed is not for it.
#[test]
fn a_set_does_not_go_back() {
    let mut a = Alone::new(&definition(), 64 << 20);
    a.commit(0..10).unwrap();
    a.fold().unwrap();
    let before = a.set.clone();
    // Nothing was committed: only the position goes on.
    a.fold().unwrap();
    a.set = before;
    assert!(matches!(a.follow(), Err(IndexError::Stale(_))));
    assert_eq!(a.index.state(), Err(Refused::Behind));
}

/// A set that has the index no more as this instance opened it ends it, though it holds nothing that shows it.
#[test]
fn a_set_that_has_another_ends_it() {
    type Edit = fn(&mut IndexSet);
    let edits: [(Edit, Refused); 4] = [
        (|set| set.invalidate(KEY).unwrap(), Refused::Invalid),
        (
            |set| assert!(set.rebuild(KEY, b"1", 0, 0).is_ok()),
            Refused::Behind,
        ),
        (|set| set.change_log(0), Refused::Behind),
        (|set| assert!(set.remove(KEY)), Refused::Behind),
    ];
    for (n, (edit, why)) in edits.into_iter().enumerate() {
        let mut a = Alone::new(&definition(), 64 << 20);
        a.follow().unwrap();
        edit(&mut a.set);
        assert!(a.follow().is_err(), "edit {n}");
        assert_eq!(a.index.state(), Err(why), "edit {n}");
    }
}

/// AC-13: a build whose rows change faster than it is done is given up.
#[test]
fn a_build_has_a_limit() {
    let small = definition().with_build_limit(4 << 10);
    let mut a = Alone::new(&small, 64 << 20);
    a.set.rebuild(KEY, b"1", 0, 0).unwrap();
    a.reopen(&small);
    a.index.caught_up();
    assert_eq!(why(a.rows()), Refused::Building);
    a.commit(0..10).unwrap();
    let waits = a.index.buffered_bytes();
    let holds = (512 << 10) + waits + waits / 2;
    assert!(a.memory.used() > holds, "what the build keeps comes on top");
    let given_up = (0..100).find_map(|n| a.commit(n * 10..n * 10 + 10).err());
    assert!(matches!(
        given_up,
        Some(IndexError::Refused(Refused::Invalid))
    ));
    assert_eq!(a.index.state(), Err(Refused::Invalid));
}

/// What a build has added waits in memory that is held, and a segment is of its range alone.
#[test]
fn a_build_counts_what_waits() {
    let mut a = Alone::new(&definition(), 64 << 20);
    let (from, to) = (key(10), Some(key(20)));
    let range = Some(KeyRange { from, to });
    let before = a.memory.used();
    let mut build = Build::new(&a.room(), &definition(), range).unwrap();
    let nothing = (a.memory.used() - before, build.buffered_bytes());
    let mut rows = |of: std::ops::Range<u64>| {
        let row = |n| change(&(n, Some(Row::random(&mut a.w.rng))));
        of.map(row).collect::<Vec<_>>()
    };
    build.add(1, rows(0..10)).unwrap();
    assert_eq!(build.buffered_bytes(), nothing.1);
    build.add(2, rows(5..25)).unwrap();
    let ten = build.buffered_bytes();
    build.add(3, rows(20..40)).unwrap();
    assert_eq!(build.buffered_bytes(), ten);
    assert!(ten > nothing.1 + 10 * 100, "{ten} bytes");
    assert!(a.memory.used() - before >= nothing.0 + ten - nothing.1);

    let mut pack = PackWriter::new(PackRef::new(7, 1, 1, 99), &*a.w.keys, vec![]);
    let segment = build.write(&mut pack).unwrap().unwrap();
    // Beside what its files take, which alignment makes seem a little more.
    let files = (128 << 10) + segment.at.region.len / 8;
    assert!(
        segment.heap >= files + 10 * 60,
        "{} and {files}",
        segment.heap
    );
    assert!(build.write(&mut pack).unwrap().is_none());
    let after = (a.memory.used() - before, build.buffered_bytes());
    assert_eq!(after, nothing);
    // The range is still the same.
    build.add(4, rows(0..10)).unwrap();
    assert_eq!(build.buffered_bytes(), nothing.1);
}

/// AC-15: a panic stays in the call. A search or a merge leaves the index as it was; a seal that did
/// not end leaves it behind.
#[test]
fn a_panic_stays_in_its_call() {
    let armed = Arc::new(AtomicBool::new(false));
    let bomb = Arc::clone(&armed);
    let of = definition().with_writer(move |_| {
        assert!(!bomb.swap(false, Ordering::Relaxed), "planted");
        Ok(())
    });
    let mut a = Alone::new(&of, 64 << 20);
    for _ in 0..2 {
        a.commit(0..100).unwrap();
        a.fold().unwrap();
    }
    let used = a.memory.used();
    let found: Result<(), _> = a.index.search(a.ts, |_| panic!("planted"));
    assert!(matches!(found, Err(IndexError::Panicked)));
    assert_eq!(a.rows().unwrap(), 80);

    armed.store(true, Ordering::Relaxed);
    assert!(matches!(a.merge(), Err(IndexError::Panicked)));
    assert_eq!((a.rows().unwrap(), a.memory.used()), (80, used));
    a.merge().unwrap();
    assert_eq!(a.rows().unwrap(), 80);

    a.commit(100..200).unwrap();
    armed.store(true, Ordering::Relaxed);
    assert!(matches!(a.fold(), Err(IndexError::Panicked)));
    assert_eq!(a.index.state(), Err(Refused::Behind));
    assert_eq!(a.memory.used(), 0);
    a.reopen(&of);
    a.index.caught_up();
    assert_eq!(
        a.rows().unwrap(),
        80,
        "without the commit that was not sealed"
    );
}
