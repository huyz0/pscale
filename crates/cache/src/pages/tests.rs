use super::*;
use bytes::Bytes;

fn pages(arena: usize) -> Pages {
    Pages::new(&PageSettings {
        arena_bytes: arena,
        overflow_bytes: 16 * PAGE,
        span_bytes: 0,
        lock: PageLock::AllowUnlocked,
    })
    .expect("an unlocked arena maps")
}

fn decode(p: &Pages, db: u64, body: &[u8]) -> Bytes {
    let t = p.begin(db);
    let mut sink = PageSink::new(p, &t);
    sink.alloc(body.len()).expect("alloc").copy_from_slice(body);
    sink.finish().expect("finish")
}

#[test]
fn a_decoded_block_lives_in_whole_arena_pages_and_reads_back() {
    let p = pages(16 * PAGE);
    let b = decode(&p, 7, &[5u8; 5000]);
    assert_eq!(&b[..], &[5u8; 5000][..]);
    assert_eq!(p.used_bytes(), 2 * PAGE, "5,000 bytes take two pages");
    assert_eq!(p.pinned(7, 1), 1);
    drop(b);
    assert_eq!(p.used_bytes(), 0);
    assert_eq!(p.pinned(7, 1), 0);
    assert_eq!(p.free_runs(), vec![(0, 16)], "freed runs coalesce");
}

#[test]
fn clones_share_the_pages_and_the_last_one_frees_them() {
    let p = pages(4 * PAGE);
    let a = decode(&p, 1, b"plaintext");
    let b = a.clone();
    drop(a);
    assert_eq!(p.used_bytes(), PAGE, "a clone still holds the page");
    assert_eq!(&b[..], b"plaintext");
    drop(b);
    assert_eq!(p.used_bytes(), 0);
}

#[test]
fn a_freed_page_is_zero_before_it_is_handed_out_again() {
    let p = pages(PAGE);
    let first = decode(&p, 1, &[0xAA; PAGE]);
    drop(first);
    let t = p.begin(1);
    let mut sink = PageSink::new(&p, &t);
    let again = sink.alloc(PAGE).expect("the one page is free again");
    assert!(
        again.iter().all(|b| *b == 0),
        "the old plaintext was zeroed"
    );
}

#[test]
fn a_replaced_or_abandoned_output_and_the_scratch_are_zeroed_and_freed() {
    let p = pages(8 * PAGE);
    let t = p.begin(1);
    {
        let mut sink = PageSink::new(&p, &t);
        sink.alloc(PAGE).expect("alloc").fill(9);
        sink.alloc(PAGE).expect("asking again replaces").fill(8);
        assert_eq!(p.used_bytes(), PAGE);
        let (out, scratch) = sink.alloc_with_scratch(10, 2 * PAGE).expect("both");
        out.fill(1);
        scratch.fill(2);
        assert_eq!(p.used_bytes(), 3 * PAGE);
        let b = sink.finish().expect("finish");
        assert_eq!(&b[..], &[1u8; 10][..]);
        assert_eq!(p.used_bytes(), PAGE, "the scratch went with the sink");
    }
    assert_eq!(p.used_bytes(), 0);
    let t2 = p.begin(1);
    let mut sink = PageSink::new(&p, &t2);
    let (a, b) = sink
        .alloc_with_scratch(4 * PAGE, 4 * PAGE)
        .expect("whole arena");
    assert!(a.iter().chain(b.iter()).all(|x| *x == 0));
}

#[test]
fn a_decode_that_asks_for_nothing_is_empty() {
    let p = pages(PAGE);
    let t = p.begin(3);
    let b = PageSink::new(&p, &t).finish().expect("empty");
    assert!(b.is_empty());
    assert_eq!(p.used_bytes(), 0);
    drop(t);
    assert_eq!(
        p.pinned(3, 1),
        1,
        "an empty block is still counted until dropped"
    );
}

#[test]
fn a_block_the_arena_cannot_fit_gets_a_mapping_of_its_own() {
    let p = pages(2 * PAGE);
    let t = p.begin(1);
    let mut sink = PageSink::new(&p, &t);
    sink.alloc(3 * PAGE).expect("own mapping").fill(4);
    let b = sink.finish().expect("finish");
    assert_eq!(b.len(), 3 * PAGE);
    assert!(b.iter().all(|x| *x == 4));
    assert_eq!(p.overflow(), (3 * PAGE as u64, 1), "not in the arena");
    assert!(p.free_runs() == vec![(0, 2)]);
}

#[test]
fn best_fit_takes_the_smallest_run_and_frees_coalesce_both_ways() {
    let p = pages(10 * PAGE);
    let a = decode(&p, 1, &[1; PAGE]);
    let b = decode(&p, 1, &[1; 3 * PAGE]);
    let c = decode(&p, 1, &[1; PAGE]);
    drop(a);
    drop(c);
    assert_eq!(p.free_runs(), vec![(0, 1), (4, 6)]);
    let d = decode(&p, 1, &[1; PAGE]);
    assert_eq!(
        p.free_runs(),
        vec![(4, 6)],
        "the one-page hole was the best fit"
    );
    drop(b);
    drop(d);
    assert_eq!(p.free_runs(), vec![(0, 10)]);
}

#[test]
fn a_ticket_begun_before_a_revoke_is_invalid_and_one_after_it_is_valid() {
    let p = pages(PAGE);
    let before = p.begin(5);
    let other = p.begin(6);
    let g = p.bump(5);
    assert!(!p.valid(&before));
    assert!(p.valid(&other), "another database is untouched");
    let after = p.begin(5);
    assert!(p.valid(&after));
    assert_eq!(g, 1);
}

#[test]
fn revocations_are_forgotten_once_no_older_decode_is_in_flight() {
    let p = pages(PAGE);
    let t = p.begin(5);
    p.bump(5);
    assert_eq!(
        lock(&p.0.epochs).revoked.len(),
        1,
        "an older decode is in flight"
    );
    drop(t);
    assert!(lock(&p.0.epochs).revoked.is_empty());
    assert!(lock(&p.0.epochs).inflight.is_empty());
    p.bump(9);
    assert!(
        lock(&p.0.epochs).revoked.is_empty(),
        "nothing in flight to outlive"
    );
}

#[test]
fn pinned_counts_only_pages_of_that_database_before_the_generation() {
    let p = pages(8 * PAGE);
    let old = decode(&p, 5, b"old");
    let other = decode(&p, 6, b"other");
    let g = p.bump(5);
    let new = decode(&p, 5, b"new");
    assert_eq!(p.pinned(5, g), 1);
    drop(old);
    assert_eq!(p.pinned(5, g), 0);
    drop((other, new));
}

/// The `/proc/self/smaps` entry of the mapping that starts at `base`: (Locked kB, VmFlags).
#[cfg(target_os = "linux")]
fn smaps(base: usize) -> (u64, String) {
    smaps_where(|range| range.start == base)
}

/// The entry of the mapping that holds `address`.
#[cfg(target_os = "linux")]
pub(super) fn smaps_of(address: usize) -> (u64, String) {
    smaps_where(|range| range.contains(&address))
}

#[cfg(target_os = "linux")]
fn smaps_where(found: impl Fn(&std::ops::Range<usize>) -> bool) -> (u64, String) {
    let text = std::fs::read_to_string("/proc/self/smaps").unwrap();
    let mut lines = text.lines();
    while let Some(l) = lines.next() {
        let ends = l.split(' ').next().and_then(|r| r.split_once('-'));
        let range = ends.and_then(|(a, b)| {
            let hex = |s| usize::from_str_radix(s, 16).ok();
            Some(hex(a)?..hex(b)?)
        });
        if !range.is_some_and(|r| found(&r)) {
            continue;
        }
        let (mut locked, mut flags) = (0, String::new());
        for l in lines.by_ref() {
            if let Some(v) = l.strip_prefix("Locked:") {
                locked = v.trim().trim_end_matches(" kB").parse().unwrap();
            }
            if let Some(v) = l.strip_prefix("VmFlags:") {
                flags = v.trim().to_string();
                break;
            }
        }
        return (locked, flags);
    }
    panic!("no such mapping");
}

#[cfg(target_os = "linux")]
#[test]
fn the_kernel_holds_the_arena_locked_and_out_of_core_dumps() {
    let p = Pages::new(&PageSettings {
        arena_bytes: 16 * PAGE,
        overflow_bytes: 0,
        span_bytes: 0,
        lock: PageLock::Required,
    })
    .expect("64 KiB locks under any memlock limit");
    assert!(p.locked() && p.must_lock());
    let (locked_kb, flags) = smaps(p.arena_base());
    assert_eq!(locked_kb, 64, "every page of the arena is locked");
    let flags: Vec<&str> = flags.split(' ').collect();
    assert!(flags.contains(&"lo"), "VM_LOCKED: {flags:?}");
    assert!(flags.contains(&"dd"), "VM_DONTDUMP: {flags:?}");
    if std::path::Path::new("/sys/kernel/mm/transparent_hugepage").exists() {
        assert!(flags.contains(&"hg"), "VM_HUGEPAGE: {flags:?}");
    }

    let unlocked = pages(16 * PAGE);
    let (_, flags) = smaps(unlocked.arena_base());
    assert!(
        flags.split(' ').any(|f| f == "dd"),
        "unlocked pages still stay out of dumps"
    );
}

#[test]
fn a_cache_whose_arena_cannot_lock_refuses_to_start_unless_allowed() {
    let refuse = |_: &MmapMut| -> io::Result<()> { Err(io::Error::other("RLIMIT_MEMLOCK")) };
    let settings = |lock| PageSettings {
        arena_bytes: 16 * PAGE,
        overflow_bytes: 0,
        span_bytes: 0,
        lock,
    };
    let refused = Pages::with_locker(&settings(PageLock::Required), &refuse);
    assert!(matches!(refused, Err(CacheError::PagesNotLocked(_))));
    let allowed = Pages::with_locker(&settings(PageLock::AllowUnlocked), &refuse)
        .expect("development may run unlocked");
    assert!(!allowed.locked() && !allowed.must_lock());
    // An unlocked arena's overflow is refused where locking is required, never unlocked.
    let p = Pages(Arc::new(Inner {
        lock: PageLock::Required,
        overflow_cap: 1 << 20,
        ..Arc::into_inner(allowed.0).unwrap()
    }));
    let t = p.begin(1);
    let mut sink = PageSink::new(&p, &t);
    assert!(matches!(sink.alloc(32 * PAGE), Err(BlobError::Refused(_))));
    for e in [
        CacheError::PagesNotLocked(io::Error::other("x")),
        CacheError::Map(io::Error::other("x")),
        CacheError::ArenaTooSmall { arena: 1, pools: 2 },
    ] {
        assert!(!e.to_string().is_empty());
    }
}

#[test]
fn overflow_mappings_are_counted_and_capped() {
    let p = pages(2 * PAGE);
    let one = decode(&p, 1, &[1; 3 * PAGE]);
    assert_eq!(p.overflow(), (3 * PAGE as u64, 1));
    assert_eq!(p.used_bytes(), 3 * PAGE, "counted with the arena's pages");
    let t = p.begin(1);
    let mut sink = PageSink::new(&p, &t);
    assert_eq!(
        sink.alloc(14 * PAGE).err(),
        Some(BlobError::PagesExhausted),
        "16 pages of overflow at most"
    );
    assert_eq!(
        p.overflow(),
        (3 * PAGE as u64, 1),
        "a refused reservation is released"
    );
    drop(one);
    assert_eq!(p.overflow(), (0, 0));
    assert!(sink.alloc(14 * PAGE).is_ok());
}

#[test]
fn a_decode_begun_before_a_revoke_counts_as_held_until_it_ends() {
    let p = pages(4 * PAGE);
    let t = p.begin(5);
    let g = p.bump(5);
    assert_eq!(p.pinned(5, g), 1, "it may yet write plaintext");
    drop(t);
    assert_eq!(p.pinned(5, g), 0);
}

#[test]
fn random_allocs_and_frees_never_overlap_and_coalesce_back_whole() {
    const PAGES: u32 = 64;
    let arena = Arc::new(Arena::new(PAGES as usize * PAGE, None).unwrap());
    let mut rng = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let mut live: Vec<(Run, u8)> = Vec::new();
    for step in 0..5_000u32 {
        if next() % 3 != 0 || live.is_empty() {
            let n = (next() % 8 + 1) as u32;
            if let Some(mut run) = arena.alloc(n) {
                assert!(run.bytes().iter().all(|b| *b == 0), "a new run is zero");
                let mark = (step % 251) as u8 + 1;
                run.bytes_mut().fill(mark);
                live.push((run, mark));
            }
        } else {
            let i = (next() % live.len() as u64) as usize;
            let (mut run, mark) = live.swap_remove(i);
            assert!(
                run.bytes().iter().all(|b| *b == mark),
                "no other run wrote here"
            );
            run.bytes_mut().fill(0);
        }
        let used: u32 = live
            .iter()
            .map(|(r, _)| r.bytes().len() as u32 / PAGE as u32)
            .sum();
        assert_eq!(arena.used(), used);
        let free: u32 = arena.free_runs().iter().map(|(_, l)| *l).sum();
        assert_eq!(free + used, PAGES);
    }
    for (run, mark) in &live {
        assert!(run.bytes().iter().all(|b| b == mark));
    }
    for (mut run, _) in live {
        run.bytes_mut().fill(0);
    }
    assert_eq!(arena.free_runs(), vec![(0, PAGES)]);
}

#[test]
fn a_kept_scratch_survives_the_blocks_allocation_and_goes_with_the_sink() {
    let p = pages(8 * PAGE);
    let t = p.begin(1);
    let mut sink = PageSink::new(&p, &t).at(4096);
    assert_eq!(sink.offset(), 4096);
    {
        let (out, scratch) = sink.alloc_keeping_scratch(3).expect("no scratch yet");
        assert_eq!((out.len(), scratch.len()), (3, 0));
    }
    sink.scratch(10)
        .expect("scratch")
        .copy_from_slice(b"ciphertext");
    sink.scratch(5)
        .expect("asking again replaces")
        .copy_from_slice(b"plain");
    assert_eq!(p.used_bytes(), 2 * PAGE, "the replaced scratch was freed");
    let (out, scratch) = sink.alloc_keeping_scratch(5).expect("both");
    assert_eq!(scratch, b"plain", "the scratch is as it was left");
    out.copy_from_slice(scratch);
    let b = sink.finish().expect("finish");
    assert_eq!(&b[..], b"plain");
    assert_eq!(p.used_bytes(), PAGE, "the scratch went with the sink");
}

/// AC-101: a decoder's workspace (zstd's context) is managed pages beside the scratch: counted
/// while the decode runs, freed with the sink, and zero when handed out again.
#[test]
fn a_decoders_workspace_is_managed_pages_freed_and_zeroed_with_the_sink() {
    let p = pages(8 * PAGE);
    let t = p.begin(1);
    let mut sink = PageSink::new(&p, &t);
    sink.scratch(PAGE).expect("scratch").fill(3);
    {
        let (out, scratch, work) = sink.alloc_with_work(10, 2 * PAGE).expect("all three");
        assert_eq!((out.len(), work.len()), (10, 2 * PAGE));
        assert!(
            scratch.iter().all(|b| *b == 3),
            "the scratch is as it was left"
        );
        work.fill(0xAB);
        out.fill(1);
    }
    assert_eq!(
        p.used_bytes(),
        4 * PAGE,
        "block, scratch and two workspace pages"
    );
    {
        let (_, _, work) = sink.alloc_with_work(10, 0).expect("no workspace");
        assert!(work.is_empty());
    }
    assert_eq!(
        p.used_bytes(),
        2 * PAGE,
        "asking again replaced the workspace"
    );
    sink.alloc_with_work(10, 2 * PAGE)
        .expect("again")
        .2
        .fill(0xCD);
    let b = sink.finish().expect("finish");
    assert_eq!(&b[..], &[0u8; 10][..], "the block was replaced too");
    assert_eq!(
        p.used_bytes(),
        PAGE,
        "the workspace and scratch went with the sink"
    );
    drop(b);
    let mut sink = PageSink::new(&p, &t);
    let again = sink.alloc(8 * PAGE).expect("every page is free again");
    assert!(
        again.iter().all(|b| *b == 0),
        "the workspace's literals were zeroed"
    );
}

/// A block past the memlock limit is refused, or kept unlocked where that is allowed.
#[test]
fn a_block_that_cannot_be_locked_follows_the_setting() {
    let full = || Err(std::io::Error::from(std::io::ErrorKind::OutOfMemory));
    assert!(lock_kept(full(), PageLock::Required).is_err());
    assert!(lock_kept(full(), PageLock::AllowUnlocked).is_ok());
    assert!(lock_kept(Ok(()), PageLock::Required).is_ok());
}
