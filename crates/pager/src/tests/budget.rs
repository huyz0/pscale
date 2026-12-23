use super::*;

#[test]
fn the_group_stays_within_its_budget() {
    let source = Pages::new(3, Mode::Now);
    let group = group(4, PATIENT);
    let (a, b) = (space(&group, &source, 8), space(&group, &source, 8));
    for page in 0..8 {
        assert_eq!(read(&a, page), right(3, page));
        assert_eq!(read(&b, page), right(3, page));
        assert!(group.usage().pages <= 4);
    }
    let usage = group.usage();
    assert_eq!((usage.pages, usage.evicted), (4, 12));
    assert_eq!(source.wiped(), 12);
    // The last ones stayed.
    assert!(a.resident(6..8) && b.resident(6..8));
}

#[test]
fn a_page_that_is_used_stays_longer() {
    let (group, source) = (group(4, PATIENT), Pages::new(3, Mode::Now));
    let space = space(&group, &source, 20);
    space.announce(0..1);
    for page in 1..20 {
        space.announce(0..1);
        read(&space, page);
    }
    let of_the_first = source.fetches().iter().filter(|f| f.contains(&0)).count();
    assert_eq!(of_the_first, 1);
}

/// A page that is passed over has had its turn, and is there all the same.
#[test]
fn who_is_passed_over_once_is_next() {
    let (group, source) = (group(4, PATIENT), Pages::new(3, Mode::Now));
    let space = space(&group, &source, 20);
    space.announce(0..2);
    space.announce(2..4);
    assert!(space.resident(0..4));
    // All of them are used again.
    space.announce(0..4);
    space.announce(10..11);
    assert!(space.resident(1..4) && !space.resident(0..1));
    space.announce(3..4);
    space.announce(11..13);
    assert!(space.resident(3..4) && !space.resident(1..2) && !space.resident(2..3));
}

#[test]
fn announcements_leave_room() {
    let (group, source) = (group(8, PATIENT), Pages::new(3, Mode::Hold));
    let space = space(&group, &source, 20);
    space.announce(0..20);
    assert_eq!(source.fetches(), [[0, 1, 2, 3, 4, 5]]);
    space.announce(10..12);
    assert_eq!(source.fetches().len(), 1);
    source.release();
    // What is there may go for them, the oldest first.
    space.announce(10..20);
    assert_eq!(source.fetches()[1], [10, 11, 12, 13, 14, 15]);
    assert!(space.resident(4..6) && !space.resident(3..4));
}

/// Others get the lock in between, and still no page pushes out one that was announced with it.
#[test]
fn a_long_announcement_goes_in_turns() {
    // The kernel counts all of a locked space, and lets many processes lock 8 MiB.
    let settings = Settings {
        locked: false,
        ..PATIENT
    };
    for mode in [Mode::Now, Mode::Hold] {
        let (group, source) = (group(100, settings), Pages::new(3, Mode::Now));
        let (old, new) = (space(&group, &source, 100), space(&group, &source, 200));
        old.announce(0..75);
        old.announce(75..100);
        assert!(old.resident(0..100));
        source.become_(mode);
        new.announce(0..200);
        let fetches = source.fetches();
        assert!(fetches[2..].iter().all(|pages| pages.len() <= 16));
        assert_eq!(fetches[2..].concat(), (0..75).collect::<Vec<_>>());
        source.release();
        assert!(new.resident(0..75));
        assert_eq!(group.usage().evicted, 75);
    }
}

#[test]
fn who_finds_no_room_waits_for_it() {
    let (group, source) = (group(2, PATIENT), Pages::new(3, Mode::Hold));
    let space = space(&group, &source, 4);
    std::thread::scope(|s| {
        let readers: Vec<_> = (0..4)
            .map(|page| {
                let space = &space;
                s.spawn(move || assert_eq!(read(space, page), right(3, page)))
            })
            .collect();
        // Never more under way than there is room for.
        until("all readers", || {
            assert!(source.held() <= 2);
            source.release();
            readers.iter().all(|r| r.is_finished())
        });
    });
    assert!(group.usage().pages <= 2);
}

#[test]
fn a_budget_shrinks_and_grows() {
    let (group, source) = (group(8, PATIENT), Pages::new(3, Mode::Now));
    let space = space(&group, &source, 8);
    (0..8).for_each(|page| assert_eq!(read(&space, page), right(3, page)));
    group.set_budget(3);
    assert_eq!((group.usage().pages, source.wiped()), (3, 5));
    group.set_budget(0);
    assert_eq!(group.usage().pages, 2);
    assert_eq!(read(&space, 0), right(3, 0));
    // Who waits for room gets it.
    source.become_(Mode::Hold);
    std::thread::scope(|s| {
        let before = group.usage().faulted;
        let first = [s.spawn(|| read(&space, 4)), s.spawn(|| read(&space, 5))];
        until("two fetches", || source.held() == 2);
        let reader = s.spawn(|| read(&space, 6));
        until("the fault", || group.usage().faulted == before + 3);
        assert_eq!(source.held(), 2);
        group.set_budget(3);
        assert_eq!(source.held(), 3);
        source.release();
        assert_eq!(reader.join().unwrap(), right(3, 6));
        for reader in first {
            reader.join().unwrap();
        }
    });
}

#[test]
fn one_group_takes_nothing_from_another() {
    let source = Pages::new(3, Mode::Now);
    let (quiet, busy) = (group(4, PATIENT), group(4, PATIENT));
    let (a, b) = (space(&quiet, &source, 4), space(&busy, &source, 64));
    (0..4).for_each(|page| assert_eq!(read(&a, page), right(3, page)));
    (0..64).for_each(|page| assert_eq!(read(&b, page), right(3, page)));
    assert!(a.resident(0..4));
    assert_eq!(quiet.usage().evicted, 0);
    assert_eq!(busy.usage().evicted, 60);
}

#[test]
fn a_space_that_goes_gives_its_room_back() {
    let (group, source) = (group(2, PATIENT), Pages::new(3, Mode::Hold));
    let (a, b) = (space(&group, &source, 2), space(&group, &source, 2));
    a.announce(0..1);
    a.announce(1..2);
    std::thread::scope(|s| {
        let reader = s.spawn(|| read(&b, 1));
        until("the fault", || group.usage().faulted == 1);
        assert_eq!(source.held(), 2);
        // Its fetches still have buffers: the room comes when they end.
        drop(a);
        assert_eq!(group.usage().fetching, 2);
        source.release();
        assert_eq!(source.held(), 1);
        source.release();
        assert_eq!(reader.join().unwrap(), right(3, 1));
    });
    drop(b);
    assert_eq!((group.usage().pages, source.wiped()), (0, 1));
}

/// One load may need two pages. With room for one, each would push the other out for ever.
#[test]
fn a_load_over_two_pages_ends() {
    let (group, source) = (group(1, PATIENT), Pages::new(3, Mode::Now));
    let space = space(&group, &source, 4);
    let bytes = &bytes(&space)[PAGE - 4..PAGE + 4];
    let word = u64::from_ne_bytes(bytes.try_into().unwrap());
    let right = [3, 3, 3, 3, 11, 11, 11, 11];
    assert_eq!(word.to_ne_bytes(), right);
}

/// Pages go under the eyes of who reads them: never is one found that is not what it was.
#[test]
fn readers_never_see_a_page_go() {
    let (group, source) = (group(8, PATIENT), Pages::new(11, Mode::Now));
    let space = space(&group, &source, 64);
    let watch = group.watch([&space]).unwrap();
    std::thread::scope(|s| {
        for thread in 0..4usize {
            let space = &space;
            s.spawn(move || {
                let mut at = thread;
                for step in 0..3000 {
                    at = (at * 29 + 17 + step) % 64;
                    if step % 5 == 0 {
                        space.announce(at..at + 3);
                    }
                    let bytes = &bytes(space)[at * PAGE..(at + 1) * PAGE];
                    let right = byte(11, at);
                    assert!(bytes.iter().step_by(1021).all(|b| *b == right));
                }
            });
        }
    });
    watch.check().unwrap();
    assert!(group.usage().evicted > 1000);
    assert!(group.usage().pages <= 8);
    drop(space);
    assert_eq!(group.usage().fetched as usize, source.wiped());
}
