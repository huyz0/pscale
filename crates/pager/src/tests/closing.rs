use super::*;

fn revoked() -> PageError {
    PageError::new("the key was revoked")
}

#[test]
fn closing_takes_every_page_for_good() {
    let (group, source) = (group(8, PATIENT), Pages::new(3, Mode::Now));
    let first = source.page(0);
    let space = group.space(source.clone(), 8, [(0, &first[..])]).unwrap();
    let watch = group.watch([&space]).unwrap();
    (1..5).for_each(|page| assert_eq!(read(&space, page), right(3, page)));
    source.become_(Mode::Hold);
    space.announce(6..8);
    let twin = group.clone();
    assert!(group.check().is_ok() && space.check().is_ok());
    twin.close(revoked());
    for closed in [group.check(), space.check()] {
        assert_eq!(closed.unwrap_err().to_string(), "the key was revoked");
    }
    assert_eq!(source.wiped(), 5);
    let usage = group.usage();
    assert_eq!((usage.pages, usage.pinned), (0, 0));
    assert_eq!(
        watch.check().unwrap_err().to_string(),
        "the key was revoked"
    );
    // What was under way is not put there.
    source.release();
    assert_eq!(group.usage().fetching, 0);
    assert!(bytes(&space).iter().all(|b| *b == 0));
    assert!(!space.resident(0..1));
    let fetches = source.fetches().len();
    space.announce(0..8);
    assert_eq!(source.fetches().len(), fetches);
    assert!(group.watch([&space]).is_err());
    assert!(group.watch([]).is_err());
    let again = group.space(source.clone(), 2, [(0, &first[..])]);
    assert_eq!(again.err().unwrap().to_string(), "the key was revoked");
    // With what was pinned in it.
    assert_eq!(source.wiped(), 6);
    // The first reason stays.
    group.close(PageError::new("another"));
    assert_eq!(
        watch.check().unwrap_err().to_string(),
        "the key was revoked"
    );
    drop(space);
    assert_eq!(source.wiped(), 6);
}

#[test]
fn closing_takes_many_pages() {
    let (group, source) = (group(100, PATIENT), Pages::new(3, Mode::Now));
    let spaces = [space(&group, &source, 40), space(&group, &source, 10)];
    spaces.iter().for_each(|space| space.announce(0..40));
    group.close(revoked());
    assert_eq!((group.usage().pages, source.wiped()), (0, 50));
}

#[test]
fn closing_lets_everybody_go() {
    let (group, source) = (group(2, PATIENT), Pages::new(3, Mode::Hold));
    let space = space(&group, &source, 8);
    std::thread::scope(|s| {
        let readers: Vec<_> = (0..5)
            .map(|page| {
                let space = &space;
                s.spawn(move || read(space, page))
            })
            .collect();
        until("the faults", || group.usage().faulted == 5);
        group.close(revoked());
        for reader in readers {
            assert_eq!(reader.join().unwrap(), [0; 3]);
        }
    });
    source.release();
    assert_eq!(source.wiped(), 0);
}

/// Closed at any time while others read, announce and evict: afterwards there is nothing.
#[test]
fn closing_beside_readers_leaves_nothing() {
    for round in 0..40 {
        let (group, source) = (group(6, PATIENT), Pages::new(3, Mode::Now));
        let space = space(&group, &source, 32);
        std::thread::scope(|s| {
            for thread in 0..3usize {
                let (space, group) = (&space, &group);
                s.spawn(move || {
                    let Ok(watch) = group.watch([space]) else {
                        return;
                    };
                    for step in 0..400 {
                        let page = (step * 13 + thread * 5) % 32;
                        space.announce(page..page + 2);
                        let found = read(space, page);
                        let ok = watch.check().is_ok();
                        assert!(!ok || found == right(3, page), "{found:?}");
                    }
                });
            }
            std::thread::sleep(Duration::from_micros(150 * round));
            group.close(revoked());
        });
        assert!(bytes(&space).iter().all(|b| *b == 0));
        let usage = group.usage();
        assert_eq!((usage.pages, usage.fetching), (0, 0));
        assert_eq!(
            usage.fetched as usize,
            source.wiped() + unput(&source, &usage)
        );
    }
}

/// How many pages were fetched and not put there, since the group was closed: never more than
/// were under way at once.
fn unput(source: &Pages, usage: &crate::Usage) -> usize {
    let unput = usage.fetched as usize - source.wiped();
    assert!(unput <= 6, "{unput}");
    unput
}

/// A space that another thread is dropping is none of the group's any more, but its pages are there.
#[test]
fn closing_waits_for_spaces_that_go() {
    /// Wipes no page before it may.
    struct Slow(Mutex<()>, AtomicUsize);
    impl Source for Slow {
        fn fetch(&self, pages: Vec<Fill>) {
            for fill in pages {
                fill.put(&vec![1; PAGE]);
            }
        }
        fn wipe(&self, page: &mut [u8]) {
            self.1.fetch_add(1, Ordering::SeqCst);
            drop(self.0.lock());
            page.fill(0);
            self.1.fetch_add(100, Ordering::SeqCst);
        }
    }
    let group = group(8, PATIENT);
    let source = Arc::new(Slow(Mutex::new(()), AtomicUsize::new(0)));
    let space = group.space(source.clone(), 4, []).unwrap();
    space.announce(0..4);
    let wiped = || source.1.load(Ordering::SeqCst);
    std::thread::scope(|s| {
        let hold = source.0.lock().unwrap();
        s.spawn(move || drop(space));
        until("the first wipe", || wiped() == 1);
        let closing = s.spawn(|| {
            group.close(revoked());
            wiped()
        });
        std::thread::sleep(Duration::from_millis(50));
        assert!(!closing.is_finished());
        drop(hold);
        assert_eq!(closing.join().unwrap(), 404);
    });
    assert_eq!(group.usage().pages, 0);
}
