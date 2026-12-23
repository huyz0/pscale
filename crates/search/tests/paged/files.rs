//! Files of made-up bytes.

use pscale_blob::BlobError;
use pscale_search::Error;
use pscale_search::open::open;

use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::common::bytes;

/// Two that are read by pages, and two that are not.
fn four(seed: u64) -> Files {
    let file = |name: &str, seed, len| (name.to_owned(), bytes(seed, len));
    vec![
        file("_0.doc", seed, 20 * PAGE + 77),
        file("_0.nvd", seed + 1, PAGE + 5),
        file("_0.pos", seed + 2, 9 * PAGE),
        file("_0.tim", seed + 3, 2 * PAGE),
    ]
}

#[test]
fn an_open_reads_heads_and_searches_the_rest() {
    let r = rig();
    let (small, large) = (vec![("a.doc".to_owned(), bytes(9, 300_000))], four(1));
    let at = r.put(1 << 20, &[(1, &small), (1, &large), (1, &large)]);
    assert_eq!(
        [at[0].region.paged, at[1].region.paged],
        [0, 29 * PAGE as u64 + 128]
    );
    let pages = r.pages(1, 12);
    let dirs = r.open(&pages, &at).unwrap();
    assert_eq!(r.gets(), 3);
    assert_eq!(pages.usage().fetched, 0);

    let watch = pages.watch(&dirs).unwrap();
    assert_eq!(read(&dirs[0], "a.doc"), small[0].1);
    for (dir, name, is) in dirs[1..].iter().flat_map(|dir| {
        let of = |(name, is): &_| (dir, String::clone(name), Vec::clone(is));
        large.iter().map(of).collect::<Vec<_>>()
    }) {
        assert_eq!(read(dir, &name), is, "{name}");
    }
    watch.check().unwrap();
    let usage = pages.usage();
    assert!(usage.pages <= 12 && usage.evicted > 20, "{usage:?}");
    // Everything is on NVMe now, for other instances too.
    let gets = r.gets();
    let whole = r
        .runtime
        .block_on(open(&r.cache, &r.keys, &r.room(1, 1 << 30), &at[..1]));
    assert_eq!(read(&whole.unwrap()[0], "a.doc"), small[0].1);
    let again = r.open(&pages, &at).unwrap();
    assert_eq!(read(&again[2], "_0.pos"), large[2].1);
    assert_eq!(r.gets(), gets);
    // Read whole, it is the same.
    let whole = r
        .runtime
        .block_on(open(&r.cache, &r.keys, &r.room(1, 1 << 30), &at[1..2]));
    for (name, is) in &large {
        assert_eq!(&read(&whole.as_ref().unwrap()[0], name), is);
    }
}

#[test]
fn a_damaged_block_fails_what_reads_its_segment() {
    let r = rig();
    let files = four(1);
    let at = r.put(0, &[(1, &files), (1, &files)]);
    // The head is right, and so are its copies.
    let bad = at[0].region.head() + 5;
    r.damage(at[0].region.block(bad).offset + 100);
    let pages = r.pages(1, 64);
    let dirs = r.open(&pages, &at).unwrap();
    let watch = pages.watch(&dirs[..1]).unwrap();
    let other = pages.watch(&dirs[1..]).unwrap();
    let got = read(&dirs[0], "_0.doc");
    // A page is right, or zeros: once one failed, so may others until a search begins anew.
    let zeros = |page: &[u8]| page.iter().all(|b| *b == 0);
    assert!(zeros(&got[5 * PAGE..6 * PAGE]));
    let both = got.chunks(PAGE).zip(files[0].1.chunks(PAGE));
    assert!({ both }.all(|(got, is)| got == is || zeros(got)));
    assert_eq!(read(&dirs[1], "_0.doc"), files[0].1);
    let why = watch.check().unwrap_err();
    let why = why.get().downcast_ref::<Error>().unwrap();
    assert!(matches!(why, Error::Read(_)), "{why:?}");
    other.check().unwrap();

    // Once the store has it right, so has whoever begins then.
    r.damage(at[0].region.block(bad).offset + 100);
    let watch = pages.watch(&dirs).unwrap();
    assert_eq!(read(&dirs[0], "_0.doc"), files[0].1);
    watch.check().unwrap();
}

#[test]
fn a_block_belongs_to_its_place() {
    let r = rig();
    let files = four(1);
    let at = r.put(0, &[(1, &files)]);
    let pages = r.pages(1, 64);
    let dirs = r.open(&pages, &at).unwrap();
    // Two whole blocks change places: their checksums are right.
    let mut object = r.store.peek(&NAME.key()).unwrap().to_vec();
    let [a, b] = [3, 4].map(|i| at[0].region.block(at[0].region.head() + i));
    let len = a.len as usize;
    let (a, b) = (a.offset as usize, b.offset as usize);
    let first = object[a..a + len].to_vec();
    object.copy_within(b..b + len, a);
    object[b..b + len].copy_from_slice(&first);
    r.store.poke(&NAME.key(), object.into());
    let watch = pages.watch(&dirs).unwrap();
    read(&dirs[0], "_0.doc");
    let why = watch.check().unwrap_err();
    assert!(matches!(why.get().downcast_ref(), Some(Error::Crypto)));
}

#[test]
fn nothing_is_read_after_a_revoke() {
    let r = rig();
    let files = four(1);
    let at = r.put(0, &[(1, &files)]);
    let pages = r.pages(1, 64);
    let dirs = r.open(&pages, &at).unwrap();
    let watch = pages.watch(&dirs).unwrap();
    assert_eq!(read(&dirs[0], "_0.pos"), files[2].1);
    let open = |name| dirs[0].open(name);
    let [doc, norms] = ["_0.doc", "_0.nvd"].map(|name| open(name).unwrap());
    r.cache.revoke(1);
    let gets = r.gets();
    // Before the pages know of it, nothing is asked for any more.
    assert!(open("_0.doc").is_err());
    assert_eq!(&norms[..], files[1].1);
    assert!(doc[5 * PAGE..15 * PAGE].iter().all(|b| *b == 0));
    assert!(watch.check().is_err());
    assert_eq!(r.gets(), gets);
    pages.close();
    assert_eq!(pages.usage().pages + pages.usage().pinned, 0);
    let why = watch.check().unwrap_err();
    assert!(matches!(why.get().downcast_ref(), Some(Error::Revoked(1))));
    assert!(pages.watch(&dirs).is_err());
    assert!(matches!(r.open(&pages, &at), Err(Error::Revoked(1))));
}

#[test]
fn memory_is_held_before_it_is_used() {
    let r = rig();
    let files = four(1);
    let at = r.put(0, &[(1, &files)]);
    let tasks = || Arc::new(OnRuntime(r.runtime.handle().clone()));
    let memory = Memory::new(200 * PAGE);
    let room = Room::new(&r.cache, 1, &memory);
    // Its pages, and as many again for those that are under way, sealed.
    let refused = Pages::new(&r.cache, &room, tasks(), limits(100));
    let exhausted = |e: &Error| {
        let Error::Read(e) = e else { return false };
        matches!(e.downcast_ref(), Some(BlobError::PagesExhausted))
    };
    assert!(refused.is_err_and(|e| exhausted(&e)));
    assert_eq!(memory.used(), 0);
    let pages = Pages::new(&r.cache, &room, tasks(), limits(40))
        .unwrap()
        .unwrap();
    let held = memory.used();
    assert!((80 * PAGE..90 * PAGE).contains(&held), "{held}");
    // No room for the head: nothing is read, however little lacks.
    let other = Room::new(&r.cache, 1, &Memory::new(1 << 30));
    for left in (0..).map(|n| n * PAGE / 2) {
        let less = memory.hold(200 * PAGE - held - left).unwrap();
        match r.open(&pages, &at) {
            Err(e) => assert!(exhausted(&e) && r.gets() == 0 && left < 60 * PAGE),
            Ok(_) => break,
        }
        assert_eq!(memory.used(), 200 * PAGE - left);
        drop(less);
    }
    assert_eq!((r.gets(), memory.used()), (1, held));
    drop(pages);
    assert_eq!(memory.used(), 0);
    // It holds what it was made for, whatever it is told later.
    let pages = Pages::new(&r.cache, &other, tasks(), limits(8))
        .unwrap()
        .unwrap();
    let dirs = r.open(&pages, &at).unwrap();
    pages.shrink(100 * PAGE);
    read(&dirs[0], "_0.doc");
    assert_eq!(pages.usage().pages, 8);
    pages.shrink(3 * PAGE);
    assert_eq!(pages.usage().pages, 3);
    drop((dirs, pages));
    let pages = Pages::new(&r.cache, &room, tasks(), limits(10))
        .unwrap()
        .unwrap();
    let held = memory.used();
    let dirs = r.open(&pages, &at).unwrap();
    assert_eq!(memory.used() - held, pages.usage().pinned * PAGE);
    assert!(pages.usage().pinned >= 6);
    drop(dirs);
    assert_eq!(memory.used(), held);
}

/// Where `what` is, a page at most each, in the memory that is kept out of core dumps (`dd`), or locked in RAM (`lo`): spans, pages and
/// what decrypts into them.
fn seen(what: &[u8], flag: &str) -> usize {
    let maps = std::fs::read_to_string("/proc/self/smaps").unwrap();
    let memory = std::fs::File::open("/proc/self/mem").unwrap();
    let mut range = 0..0;
    let mut hits = 0;
    let mut page = vec![0; 4096];
    for line in maps.lines() {
        let hex = |s| u64::from_str_radix(s, 16);
        let first = line.split(' ').next().unwrap().split_once('-');
        if let Some((Ok(from), Ok(to))) = first.map(|(a, b)| (hex(a), hex(b))) {
            range = from..to;
        }
        if line.starts_with("VmFlags:") && line.split(' ').any(|f| f == flag) {
            for at in range.clone().step_by(page.len()) {
                // One that is not there cannot be read so.
                let there = memory.read_exact_at(&mut page, at).is_ok();
                hits += usize::from(there && page.windows(what.len()).any(|w| w == what));
            }
        }
    }
    hits
}

/// Not without need: a limit on locked memory, which counts a segment as if all of it were there,
/// would refuse it.
#[test]
fn pages_are_locked_where_they_must_be() {
    for (lock, span_bytes, locked) in [
        (PageLock::Required, 4 << 20, 4),
        (PageLock::AllowUnlocked, 512 << 20, 0),
    ] {
        let r = rig_with(lock, span_bytes);
        // Bytes that no other test has, nor the other time.
        let mark: Vec<u8> = (0..32u8)
            .map(|i| i.wrapping_mul(41) ^ 0x33 ^ locked)
            .collect();
        let files = vec![("a.doc".to_owned(), mark.repeat(9 * PAGE / 32))];
        let at = r.put(0, &[(1, &files)]);
        let pages = r.pages(1, 8);
        let dirs = r.open(&pages, &at).unwrap();
        let watch = pages.watch(&dirs).unwrap();
        let file = dirs[0].open("a.doc").unwrap();
        let there = &file[2 * PAGE..6 * PAGE];
        assert_eq!(there, &files[0].1[2 * PAGE..6 * PAGE]);
        watch.check().unwrap();
        assert_eq!(pages.usage().pages, 4);
        // Of the kernel's pages, 16 are one of ours. Its first and last stay as copies.
        let all = usize::from(locked > 0) * (4 + 2) * 16;
        assert_eq!(seen(&mark, "lo"), all);
        assert_eq!(seen(&mark, "dd"), (4 + 2) * 16);
    }
}

#[test]
fn a_revoke_leaves_no_plaintext() {
    let r = rig();
    // Bytes that no other test has.
    let mark: Vec<u8> = (0..32u8).map(|i| i.wrapping_mul(37) ^ 0x5a).collect();
    let files = vec![("a.doc".to_owned(), mark.repeat(40 * PAGE / 32))];
    let at = r.put(0, &[(1, &files)]);
    let tasks = Arc::new(Kept::default());
    let room = r.room(1, 1 << 30);
    let pages = Pages::new(&r.cache, &room, tasks.clone(), limits(100));
    let pages = pages.unwrap().unwrap();
    let dirs = r.open(&pages, &at).unwrap();
    let watch = pages.watch(&dirs).unwrap();
    let file = dirs[0].open("a.doc").unwrap();
    let ask = |of: std::ops::Range<usize>| {
        lucene_store::prefetch(&[&file[of.start * PAGE..of.end * PAGE]]).unwrap();
        let task = tasks.0.lock().unwrap().pop().unwrap();
        assert!(tasks.0.lock().unwrap().is_empty());
        task
    };
    r.runtime.block_on(ask(1..9));
    assert_eq!(pages.usage().pages, 8);
    assert!(seen(&mark, "dd") >= 8 * 16);

    // Two reads are under way, one of which waits for its GET.
    let [mut asked, not_asked] = [ask(9..20), ask(20..30)];
    let latency = Duration::from_millis(100);
    r.store.set_faults(Faults {
        latency,
        ..Faults::NONE
    });
    let gets = r.gets();
    r.runtime.block_on(async {
        let once = std::future::poll_fn(|cx| std::task::Poll::Ready(asked.as_mut().poll(cx)));
        assert!(once.await.is_pending());
    });
    r.cache.revoke(1);
    r.runtime.block_on(asked);
    r.runtime.block_on(not_asked);
    let usage = pages.usage();
    assert_eq!((usage.pages, usage.fetching, r.gets()), (8, 0, gets + 1));
    assert!(watch.check().is_err());
    pages.close();
    assert!(pages.check().is_err() && dirs[0].open("a.doc").is_err());
    assert_eq!(seen(&mark, "dd"), 0);
}

#[test]
fn a_runtime_that_has_ended_fails_the_reads() {
    /// Drops what it should run. How many of those were within others, at most.
    #[derive(Default)]
    struct Ended(AtomicUsize, AtomicUsize);
    impl Tasks for Ended {
        fn run(&self, task: BoxFuture<'static, ()>) {
            let within = self.0.fetch_add(1, Ordering::Relaxed);
            self.1.fetch_max(within, Ordering::Relaxed);
            drop(task);
            self.0.fetch_sub(1, Ordering::Relaxed);
        }
    }
    let r = rig();
    let files = vec![("a.doc".to_owned(), vec![1; 600 * PAGE])];
    let at = r.put(0, &[(1, &files)]);
    let room = r.room(1, 1 << 30);
    let tasks = Arc::new(Ended::default());
    let pages = Pages::new(&r.cache, &room, tasks.clone(), limits(800));
    let pages = pages.unwrap().unwrap();
    let dirs = r.open(&pages, &at).unwrap();
    let watch = pages.watch(&dirs).unwrap();
    let file = dirs[0].open("a.doc").unwrap();
    lucene_store::prefetch(&[&file[..]]).unwrap();
    assert!(watch.check().is_err());
    assert_eq!((pages.usage().fetching, pages.usage().pages), (0, 0));
    // However many wait, the stack has one.
    assert_eq!(tasks.1.load(Ordering::Relaxed), 0);
    // Closed, though the database was not revoked: what stays of a segment has gone as well.
    assert!(dirs[0].open("a.doc").is_ok() && pages.check().is_ok());
    pages.close();
    assert!(dirs[0].open("a.doc").is_err() && pages.check().is_err());
    assert!(r.open(&pages, &at).is_err());
}

#[test]
fn so_many_reads_are_under_way_and_no_more() {
    let r = rig();
    let files = vec![("a.doc".to_owned(), bytes(1, 400 * PAGE))];
    let at = r.put(0, &[(1, &files)]);
    let tasks = Arc::new(Kept::default());
    let room = r.room(1, 1 << 30);
    let pages = Pages::new(&r.cache, &room, tasks.clone(), limits(400));
    let pages = pages.unwrap().unwrap();
    let dirs = r.open(&pages, &at).unwrap();
    let watch = pages.watch(&dirs).unwrap();
    let file = dirs[0].open("a.doc").unwrap();
    lucene_store::prefetch(&[&file[..]]).unwrap();
    assert!(!lucene_store::is_resident(&file[..]));
    let run = |task| r.runtime.block_on(task);
    let kept = || std::mem::take(&mut *tasks.0.lock().unwrap());
    let first = kept();
    assert_eq!(first.len(), 256 / 16);
    let mut later = 0;
    for task in first {
        run(task);
        later += tasks.0.lock().unwrap().len();
    }
    assert!(later > 0);
    // One that the runtime drops fails its pages, and gives its room back.
    let mut rest = kept();
    drop(rest.pop());
    rest.into_iter().for_each(run);
    for task in std::iter::from_fn(|| tasks.0.lock().unwrap().pop()) {
        run(task);
    }
    assert!(watch.check().is_err());
    assert_eq!(pages.usage().fetching, 0);
    // One announcement asks for three quarters of what may be there: 18 reads of 16, and one of 12.
    assert_eq!(pages.usage().pages, 300 - 12);
}
