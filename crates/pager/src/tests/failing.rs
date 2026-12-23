use super::*;

fn why(e: &PageError) -> String {
    e.to_string()
}

#[test]
fn a_failed_read_fails_the_searches_over_its_space_only() {
    let group = group(8, PATIENT);
    let (bad, good) = (Pages::new(3, Mode::Fail), Pages::new(5, Mode::Now));
    let (a, b) = (space(&group, &bad, 4), space(&group, &good, 4));
    let (first, both) = (group.watch([&a]).unwrap(), group.watch([&a, &b]).unwrap());
    let other = group.watch([&b]).unwrap();
    assert_eq!(read(&a, 1), [0; 3]);
    // Once it failed nothing more is tried.
    assert_eq!(read(&a, 2), [0; 3]);
    assert_eq!(bad.fetches(), [[1]]);
    a.announce(0..4);
    assert_eq!(bad.fetches().len(), 1);
    assert_eq!(read(&b, 1), right(5, 1));
    assert_eq!(why(&first.check().unwrap_err()), "the store is away");
    assert_eq!(why(&both.check().unwrap_err()), "the store is away");
    other.check().unwrap();
    assert!(!a.resident(1..2));

    // The next search tries again, without the zeros of before.
    bad.become_(Mode::Now);
    let again = group.watch([&a, &b]).unwrap();
    for page in 0..4 {
        assert_eq!(read(&a, page), right(3, page));
    }
    again.check().unwrap();
    // Who saw zeros fails still.
    assert!(first.check().is_err());
}

/// Whichever of several searches ends, the others learn of a failure.
#[test]
fn a_search_that_ends_takes_no_other_along() {
    for gone in 0..4 {
        let (group, source) = (group(8, PATIENT), Pages::new(3, Mode::Fail));
        let space = space(&group, &source, 4);
        let mut watches = [(); 4]
            .map(|()| group.watch([&space]).unwrap())
            .into_iter()
            .collect::<Vec<_>>();
        watches.remove(gone);
        read(&space, 0);
        let failed = |w: &crate::Watch| w.check().is_err();
        assert!(watches.iter().all(failed), "without {gone}");
    }
}

#[test]
fn a_failure_is_not_tried_again_at_once() {
    let settings = Settings {
        retry: Duration::from_millis(300),
        ..PATIENT
    };
    let (group, source) = (group(8, settings), Pages::new(3, Mode::Fail));
    let space = space(&group, &source, 4);
    let watch = group.watch([&space]).unwrap();
    read(&space, 0);
    assert!(watch.check().is_err());
    let begin = Instant::now();
    source.become_(Mode::Now);
    while let Err(e) = group.watch([&space]) {
        assert_eq!(why(&e), "the store is away");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(begin.elapsed() > Duration::from_millis(250));
    assert_eq!(read(&space, 0), right(3, 0));
}

#[test]
fn a_source_that_panics_or_forgets_has_failed() {
    let (group, source) = (group(8, PATIENT), Pages::new(3, Mode::Panic));
    let space = space(&group, &source, 4);
    let watch = group.watch([&space]).unwrap();
    assert_eq!(read(&space, 0), [0; 3]);
    let gone = why(&watch.check().unwrap_err());
    assert_eq!(gone, "the read of a page was given up");
    // An announcement that nobody waited for fails the search too.
    source.become_(Mode::Hold);
    let watch = group.watch([&space]).unwrap();
    space.announce(1..3);
    source.held.lock().unwrap().clear();
    assert!(watch.check().is_err());
    assert_eq!(group.usage().fetching, 0);
}

#[test]
fn a_search_ends_at_its_limit() {
    let settings = Settings {
        limit: Duration::from_millis(200),
        ..PATIENT
    };
    let (group, source) = (group(2, settings), Pages::new(3, Mode::Hold));
    let (a, b) = (space(&group, &source, 40), space(&group, &source, 40));
    let watch = group.watch([&a, &b]).unwrap();
    let begin = Instant::now();
    std::thread::scope(|s| {
        for thread in 0..4 {
            let (a, b) = (&a, &b);
            s.spawn(move || {
                for page in 0..40 {
                    assert_eq!(read(if thread < 2 { a } else { b }, page), [0; 3]);
                }
            });
        }
    });
    let took = begin.elapsed();
    assert!(took >= Duration::from_millis(200), "{took:?}");
    assert!(took < Duration::from_millis(1200), "{took:?}");
    let error = watch.check().unwrap_err();
    let error = error.get().downcast_ref::<std::io::Error>().unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    // What comes late is not put over the zeros, and gives its room back.
    source.release();
    assert_eq!(group.usage().fetching, 0);
    assert_eq!(group.usage().pages, 0);
    source.become_(Mode::Now);
    let watch = group.watch([&a, &b]).unwrap();
    assert_eq!(read(&a, 0), right(3, 0));
    watch.check().unwrap();
}

/// A search that takes longer than the limit does not fail one that began after it.
#[test]
fn the_limit_counts_from_the_last_search() {
    let settings = Settings {
        limit: Duration::from_millis(400),
        ..PATIENT
    };
    let (group, source) = (group(4, settings), Pages::new(3, Mode::Hold));
    let space = space(&group, &source, 4);
    let _old = group.watch([&space]).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let new = group.watch([&space]).unwrap();
    std::thread::scope(|s| {
        let reader = s.spawn(|| read(&space, 0));
        until("the fault", || source.held() == 1);
        std::thread::sleep(Duration::from_millis(50));
        source.release();
        assert_eq!(reader.join().unwrap(), right(3, 0));
    });
    new.check().unwrap();
}

/// Wherever in a space it waits.
#[test]
fn a_search_ends_at_its_limit_in_the_last_bytes() {
    let settings = Settings {
        limit: Duration::from_millis(100),
        ..PATIENT
    };
    let (group, source) = (group(4, settings), Pages::new(3, Mode::Hold));
    let space = space(&group, &source, 3);
    let watch = group.watch([&space]).unwrap();
    assert_eq!(bytes(&space)[3 * PAGE - 1], 0);
    watch.check().unwrap_err();
    source.release();
}

/// The later search, whose limit counts while it runs, ends first.
#[test]
fn a_limit_that_comes_before_another_is_kept() {
    let settings = Settings {
        limit: Duration::from_millis(700),
        ..PATIENT
    };
    let (group, source) = (group(4, settings), Pages::new(3, Mode::Hold));
    let space = space(&group, &source, 4);
    let begin = Instant::now();
    let _first = group.watch([&space]).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    let later = group.watch([&space]).unwrap();
    std::thread::scope(|s| {
        let slow = s.spawn(|| read(&space, 0));
        until("the first fault", || source.held() == 1);
        drop(later);
        assert_eq!(read(&space, 1), [0; 3]);
        let took = begin.elapsed();
        assert!(took >= Duration::from_millis(700), "{took:?}");
        assert!(took < Duration::from_millis(1000), "{took:?}");
        assert_eq!(slow.join().unwrap(), [0; 3]);
    });
    source.release();
}

#[test]
fn a_search_that_ended_sets_no_limit() {
    let settings = Settings {
        limit: Duration::from_millis(300),
        ..PATIENT
    };
    let (group, source) = (group(4, settings), Pages::new(3, Mode::Hold));
    let space = space(&group, &source, 4);
    drop(group.watch([&space]).unwrap());
    std::thread::sleep(Duration::from_millis(350));
    std::thread::scope(|s| {
        let reader = s.spawn(|| read(&space, 0));
        until("the fault", || source.held() == 1);
        std::thread::sleep(Duration::from_millis(50));
        source.release();
        assert_eq!(reader.join().unwrap(), right(3, 0));
    });
}

#[test]
fn who_waits_for_room_when_a_read_fails_is_answered() {
    let (group, source) = (group(2, PATIENT), Pages::new(3, Mode::Hold));
    let space = space(&group, &source, 4);
    let watch = group.watch([&space]).unwrap();
    std::thread::scope(|s| {
        let readers: Vec<_> = (0..3)
            .map(|page| {
                let space = &space;
                s.spawn(move || read(space, page))
            })
            .collect();
        until("the faults", || group.usage().faulted == 3);
        let held = source.held.lock().unwrap().pop().unwrap();
        held.fail(PageError::new("one is enough"));
        until("two answers", || {
            readers.iter().filter(|r| r.is_finished()).count() == 2
        });
        // What is under way is waited for.
        source.release();
        let found = readers.into_iter().map(|r| r.join().unwrap());
        assert_eq!(found.filter(|bytes| *bytes == [0; 3]).count(), 2);
    });
    assert_eq!(why(&watch.check().unwrap_err()), "one is enough");
    assert_eq!(source.held(), 0);
    // Whoever waited for room got no page for it.
    assert_eq!(source.fetches().concat().len(), 2);
}

#[test]
fn a_failure_outlives_its_space() {
    let (group, source) = (group(8, PATIENT), Pages::new(3, Mode::Fail));
    let space = space(&group, &source, 4);
    let watch = group.watch([&space]).unwrap();
    assert_eq!(read(&space, 0), [0; 3]);
    drop(space);
    assert_eq!(why(&watch.check().unwrap_err()), "the store is away");
}

/// The store hangs, then it is back: what comes of the first fetch then says nothing about the second.
#[test]
fn a_fetch_that_was_given_up_fails_nobody() {
    let settings = Settings {
        limit: Duration::from_millis(50),
        ..PATIENT
    };
    let (group, source) = (group(8, settings), Pages::new(3, Mode::Hold));
    let space = space(&group, &source, 4);
    let watch = group.watch([&space]).unwrap();
    assert_eq!(read(&space, 0), [0; 3]);
    assert!(watch.check().is_err());
    let old = source.held.lock().unwrap().pop().unwrap();
    let watch = group.watch([&space]).unwrap();
    space.announce(0..1);
    old.fail(PageError::new("too late"));
    source.release();
    assert!(space.resident(0..1));
    assert_eq!(read(&space, 0), right(3, 0));
    watch.check().unwrap();
    assert_eq!((group.usage().pages, group.usage().fetching), (1, 0));
}

/// Whatever a source does, others' faults are heard.
#[test]
fn the_thread_that_hears_faults_lives_on() {
    /// Its pages are right; the rest of it panics.
    struct Bad(Vec<u8>);
    impl Source for Bad {
        fn fetch(&self, pages: Vec<Fill>) {
            pages.into_iter().for_each(|fill| fill.put(&self.0));
        }
        fn wipe(&self, _: &mut [u8]) {
            panic!("a wipe that panics");
        }
    }
    impl Drop for Bad {
        fn drop(&mut self) {
            assert!(self.0.is_empty(), "a source whose end panics");
        }
    }
    let settings = Settings {
        limit: Duration::MAX,
        ..PATIENT
    };
    let group = group(2, settings);
    let bad = Arc::new(Bad(vec![9; PAGE]));
    let space = group.space(bad, 8, []).unwrap();
    for page in (0..8).chain(0..8) {
        assert_eq!(read(&space, page), [9; 3]);
    }
    assert!(group.watch([&space]).unwrap().check().is_ok());
    std::mem::forget(space);
}

/// One wait ends in time, and a later one in the same space does not: the second is ended too.
#[test]
fn a_later_wait_ends_too() {
    let settings = Settings {
        limit: Duration::from_millis(200),
        ..PATIENT
    };
    let (group, source) = (group(8, settings), Pages::new(3, Mode::Hold));
    let space = space(&group, &source, 4);
    std::thread::scope(|s| {
        let first = s.spawn(|| read(&space, 0));
        until("the first fault", || source.held() == 1);
        std::thread::sleep(Duration::from_millis(100));
        source.release();
        assert_eq!(first.join().unwrap(), right(3, 0));
        let begin = Instant::now();
        assert_eq!(read(&space, 1), [0; 3]);
        let took = begin.elapsed();
        assert!(took >= Duration::from_millis(200), "{took:?}");
        assert!(took < Duration::from_millis(1200), "{took:?}");
    });
}
