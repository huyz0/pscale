//! Segments in locked memory: written there, sealed, and read back through the cache.

#[path = "../common/mod.rs"]
mod common;
mod refused;

use std::sync::Arc;
use std::time::Duration;

use common::{Files, TestKeys, bytes};
use futures_util::future::join;
use lucene_store::{DataOutput, Directory, IndexOutput};
use proptest::prelude::*;
use pscale_blob::{
    Blob, BlobError, BlobSettings, Faults, MemStore, Op, Timer, VirtualTime, block_on,
};
use pscale_cache::{Cache, CacheSettings, MemDevice, NvmeSettings, PageLock, PageSettings, Span};
use pscale_search::open::{READ, READS, open};
use pscale_search::pack::{BLOCK, Placed};
use pscale_search::{Error, Memory, PackDirectory, PackRef, PackWriter, Room};

const MIB: usize = 1 << 20;
const NAME: PackRef = PackRef {
    bucket: 7,
    id: 1 << 100,
};

struct Rig {
    time: VirtualTime,
    store: MemStore,
    device: MemDevice,
    cache: Cache,
    keys: TestKeys,
}

fn cache(time: &VirtualTime, store: &MemStore, device: &MemDevice, span_bytes: usize) -> Cache {
    let blob = Blob::new(
        Arc::new(store.clone()),
        Arc::new(time.clone()),
        BlobSettings::default(),
        9,
    );
    let settings = CacheSettings {
        ram_data_bytes: 1 << 16,
        ram_meta_bytes: 1 << 16,
        ram_shards: 1,
        nvme: NvmeSettings {
            region_bytes: 16 << 20,
            flush_bytes: 1 << 20,
        },
        warm_share: 0.5,
        pages: PageSettings {
            arena_bytes: 1 << 18,
            overflow_bytes: 0,
            span_bytes,
            lock: PageLock::AllowUnlocked,
        },
    };
    Cache::new(blob, Some(Arc::new(device.clone())), &settings).unwrap()
}

fn rig() -> Rig {
    let time = VirtualTime::new();
    let store = MemStore::new(Arc::new(time.clone()), 3);
    let device = MemDevice::new(128 << 20);
    let cache = cache(&time, &store, &device, 256 * MIB);
    let keys = TestKeys::new();
    Rig {
        time,
        store,
        device,
        cache,
        keys,
    }
}

/// Writes files as lucene-rust does.
fn write(dir: &PackDirectory, files: &Files) {
    for (name, body) in files {
        let mut out = dir.create_output(name).unwrap();
        for some in body.chunks(3_000) {
            out.write_bytes(some);
        }
        out.close().unwrap();
    }
}

fn files_of(dir: &PackDirectory) -> Files {
    let names = dir.list_all().unwrap();
    let file = |n: String| {
        let body = dir.open(&n).unwrap().to_vec();
        assert_eq!(dir.file_length(&n).unwrap(), body.len() as u64);
        (n, body)
    };
    names.into_iter().map(file).collect()
}

fn room_in(cache: &Cache, db: u64) -> Room {
    Room::new(cache, db, &Memory::new(1 << 30))
}

impl Rig {
    fn room(&self, db: u64) -> Room {
        room_in(&self.cache, db)
    }

    /// Puts a pack with a segment of each of `segments`.
    fn put(&self, segments: &[(u64, &Files)]) -> Vec<Placed> {
        let mut w = PackWriter::new(NAME, &self.keys, Vec::new());
        let add = |(db, files): &(u64, &Files)| {
            let dir = PackDirectory::create(self.room(*db));
            write(&dir, files);
            dir.seal_into(&mut w).unwrap()
        };
        let placed = segments.iter().map(add).collect();
        let pack = w.finish().unwrap();
        block_on(&self.time, pack.put(self.cache.blob())).unwrap();
        placed
    }

    fn open(&self, db: u64, of: &[Placed]) -> pscale_search::Result<Vec<PackDirectory>> {
        block_on(
            &self.time,
            open(&self.cache, &self.keys, &self.room(db), of),
        )
    }

    fn gets(&self) -> u64 {
        self.store.served(Op::Get)
    }

    /// Bytes mapped for spans.
    fn mapped(&self) -> u64 {
        self.cache.stats().span_bytes
    }

    fn damage(&self, at: u64) {
        let mut object = self.store.peek(&NAME.key()).unwrap().to_vec();
        object[at as usize] ^= 1;
        self.store.poke(&NAME.key(), object.into());
    }
}

fn one(n: usize) -> Files {
    vec![("_0.cfs".into(), bytes(n as u64, n))]
}

fn error<T>(got: pscale_search::Result<T>) -> Error {
    got.err().expect("refused")
}

fn cause(e: &Error) -> Option<&BlobError> {
    let Error::Read(e) = e else { return None };
    e.downcast_ref()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(40))]

    #[test]
    fn what_was_written_is_read(
        sizes in prop::collection::vec(prop_oneof![0..200usize, 0..300_000usize, Just(8_192), Just(BLOCK)], 1..12),
    ) {
        let r = rig();
        let files: Files = sizes
            .iter()
            .enumerate()
            .map(|(i, n)| (format!("_{i:02}.f"), bytes(i as u64, *n)))
            .collect();
        let dir = PackDirectory::create(r.room(5));
        write(&dir, &files);
        prop_assert_eq!(&files_of(&dir), &files);
        let sizes = dir.sizes();
        prop_assert_eq!(sizes.len(), files.len());
        prop_assert!(sizes.iter().zip(&files).all(|(s, f)| s.0 == f.0 && s.1 == f.1.len() as u64));

        let at = r.put(&[(4, &one(10)), (5, &files)]);
        let read = r.open(5, &at[1..]).unwrap();
        prop_assert_eq!(files_of(&read[0]), files);
        // The wrong database's key opens nothing.
        prop_assert!(matches!(r.open(4, &at[1..]), Err(Error::Crypto)));
    }
}

#[test]
fn the_directory_keeps_lucenes_rules() {
    let r = rig();
    let dir = PackDirectory::create(r.room(1));
    let kind = |e: lucene_store::Error| match e {
        lucene_store::Error::Io(e) => e.kind(),
        e => panic!("{e}"),
    };
    let missing = std::io::ErrorKind::NotFound;
    assert_eq!(kind(dir.open("a").err().unwrap()), missing);
    assert_eq!(kind(dir.file_length("a").unwrap_err()), missing);
    assert_eq!(kind(dir.delete_file("a").unwrap_err()), missing);
    assert_eq!(kind(dir.rename("a", "b").unwrap_err()), missing);

    // Listed at once, there once closed.
    let mut out = dir.create_output("a").unwrap();
    out.write_bytes(b"one");
    assert_eq!(dir.list_all().unwrap(), ["a"]);
    assert_eq!(dir.file_length("a").unwrap(), 0);
    assert_eq!(kind(dir.open("a").err().unwrap()), missing);
    let mut w = PackWriter::new(NAME, &r.keys, Vec::new());
    assert!(matches!(dir.seal_into(&mut w), Err(Error::Internal(_))));
    assert!(dir.sizes().is_empty());
    let there = std::io::ErrorKind::AlreadyExists;
    assert_eq!(kind(dir.create_output("a").err().unwrap()), there);
    out.close().unwrap();
    let a = dir.open("a").unwrap();
    dir.rename("a", "b").unwrap();
    assert_eq!(files_of(&dir), [("b".to_owned(), b"one".to_vec())]);

    // An open file outlives its name, and one deleted while it is written stays deleted.
    dir.delete_file("b").unwrap();
    assert_eq!(&a[..], b"one");
    let mut out = dir.create_output("c").unwrap();
    out.write_bytes(b"two");
    dir.delete_file("c").unwrap();
    out.close().unwrap();
    assert!(dir.list_all().unwrap().is_empty());

    let one = dir.create_temp_output("t", "x").unwrap();
    let two = dir.create_temp_output("t", "x").unwrap();
    assert_ne!(one.name(), two.name());
    drop((one, two));
    dir.sync(&["b".into()]).unwrap();
    dir.sync_meta_data().unwrap();
    let held = dir.obtain_lock("write.lock").unwrap();
    assert!(dir.obtain_lock("write.lock").is_err());
    drop(held);

    let at = r.put(&[(1, &self::one(5))]);
    let read = r.open(1, &at).unwrap().remove(0);
    let ro = std::io::ErrorKind::ReadOnlyFilesystem;
    assert_eq!(kind(read.create_output("a").err().unwrap()), ro);
    assert_eq!(kind(read.create_temp_output("a", "b").err().unwrap()), ro);
    assert_eq!(kind(read.delete_file("_0.cfs").unwrap_err()), ro);
    assert_eq!(kind(read.rename("_0.cfs", "b").unwrap_err()), ro);
    assert_eq!(kind(read.sync(&[]).unwrap_err()), ro);
    assert_eq!(kind(read.sync_meta_data().unwrap_err()), ro);
}

/// A closed file holds its own size, not that of the pieces it was written in.
#[test]
fn a_closed_file_takes_no_more_than_its_pages() {
    let r = rig();
    let memory = Memory::new(MIB);
    let dir = PackDirectory::create(Room::new(&r.cache, 1, &memory));
    let mut out = dir.create_output("a").unwrap();
    out.write_bytes(b"one");
    out.close().unwrap();
    assert_eq!(memory.used(), 4096);
}

/// AC-4: each range once, at most 8 MiB, in one round; nothing from what is on NVMe.
#[test]
fn an_open_is_one_round_of_large_gets() {
    let r = rig();
    let (large, small) = (one(20 * MIB), one(10));
    let at = r.put(&[(1, &large), (1, &small)]);
    let latency = Duration::from_millis(20);
    r.store.set_faults(Faults {
        latency,
        ..Faults::NONE
    });
    let start = r.time.now();
    let room = r.room(1);
    let both = block_on(&r.time, async {
        let one = open(&r.cache, &r.keys, &room, &at);
        let two = open(&r.cache, &r.keys, &room, &at);
        join(one, two).await
    });
    assert_eq!(r.time.now().since(start), latency, "one round");
    assert_eq!(
        r.gets(),
        4,
        "three for the large one, and two callers share them"
    );
    for dirs in [both.0.unwrap(), both.1.unwrap()] {
        assert_eq!(files_of(&dirs[0]), large);
        assert_eq!(files_of(&dirs[1]), small);
    }
    let meter = r.cache.blob().meter();
    assert_eq!(meter.count(Op::List), 0);

    r.open(1, &at).unwrap();
    assert_eq!(r.gets(), 4, "on NVMe");
    // Another process on the same device.
    r.cache.shutdown();
    let again = cache(&r.time, &r.store, &r.device, 64 * MIB);
    let dirs = block_on(&r.time, open(&again, &r.keys, &room_in(&again, 1), &at)).unwrap();
    assert_eq!(files_of(&dirs[0]), large);
    assert_eq!(r.gets(), 4);
    assert_eq!(again.stats().ram_hits, 0);
    assert_eq!(again.ram_bytes(), (0, 0), "no second copy");
    // The sealed bytes that an open holds have a bound.
    const { assert!(READ * READS <= 128 * MIB && READ <= 8 * MIB) };
}

/// AC-2: the cache's device holds sealed bytes only.
#[test]
fn no_plaintext_reaches_the_device() {
    let r = rig();
    let secret = b"a very secret sentence";
    let files: Files = vec![("a".into(), secret.repeat(9_000))];
    let at = r.put(&[(1, &files)]);
    r.open(1, &at).unwrap();
    r.cache.shutdown();
    let mut all = vec![0; 64 << 20];
    pscale_cache::BlockDevice::read_at(&r.device, &mut all, 0).unwrap();
    assert!(all.iter().any(|b| *b != 0), "something was written");
    assert!(!all.windows(secret.len()).any(|w| w == secret));
}

/// Spans go between threads, as the files of an index do.
#[test]
fn spans_are_shared_between_threads() {
    fn shared<T: Send + Sync>() {}
    shared::<Span>();
    shared::<PackDirectory>();
}
