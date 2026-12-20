use super::*;

fn pages(arena: usize) -> Pages {
    Pages::new(&PageSettings {
        arena_bytes: arena,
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
    assert_eq!(p.used_bytes(), 0, "not in the arena");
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

#[cfg(target_os = "linux")]
#[test]
fn a_locked_arena_is_locked_and_an_oversized_one_is_refused_when_locking_is_required() {
    let p = Pages::new(&PageSettings {
        arena_bytes: 16 * PAGE,
        lock: PageLock::Required,
    })
    .expect("64 KiB fits any memlock limit");
    assert!(p.locked());
    let refused = Pages::new(&PageSettings {
        arena_bytes: 1 << 40,
        lock: PageLock::Required,
    });
    assert!(matches!(
        refused,
        Err(CacheError::PagesNotLocked(_)) | Err(CacheError::Map(_))
    ));
    let unlocked = Pages::new(&PageSettings {
        arena_bytes: 16 << 20,
        lock: PageLock::AllowUnlocked,
    })
    .expect("unlocked is allowed");
    assert!(!unlocked.locked() || unlocked.used_bytes() == 0);
    assert!(
        CacheError::Map(io::Error::other("x"))
            .to_string()
            .contains("mapped")
    );
}
