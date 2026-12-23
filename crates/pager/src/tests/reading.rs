use super::*;

#[test]
fn a_page_comes_when_it_is_read() {
    let (group, source) = (group(8, PATIENT), Pages::new(3, Mode::Now));
    let space = space(&group, &source, 5);
    assert_eq!(bytes(&space).len(), 5 * PAGE);
    assert!(!space.resident(0..5));
    let watch = group.watch([&space]).unwrap();
    for page in [4, 0, 4, 2] {
        assert_eq!(read(&space, page), right(3, page));
        // The reader goes on a moment before that is noted.
        until("the note", || space.resident(page..page + 1));
    }
    watch.check().unwrap();
    assert_eq!(source.fetches(), [[4], [0], [2]]);
    let usage = group.usage();
    assert_eq!((usage.pages, usage.fetching), (3, 0));
    assert_eq!((usage.faulted, usage.fetched), (3, 3));
    drop((watch, space));
    assert_eq!(source.wiped(), 3);
    assert_eq!(group.usage().pages, 0);
}

#[test]
fn what_is_announced_comes_together() {
    let (group, source) = (group(16, PATIENT), Pages::new(9, Mode::Hold));
    let space = space(&group, &source, 10);
    space.announce(1..4);
    space.announce(2..6);
    space.announce(8..20);
    assert_eq!(source.fetches(), [vec![1, 2, 3], vec![4, 5], vec![8, 9]]);
    assert_eq!(group.usage().fetching, 7);
    assert!(!space.resident(1..2));
    source.release();
    assert!(space.resident(1..6) && space.resident(8..10) && !space.resident(0..2));
    // Around what is there.
    source.become_(Mode::Now);
    space.announce(0..10);
    assert_eq!(source.fetches()[3..], [vec![0], vec![6, 7]]);
    assert_eq!(group.usage().faulted, 0);
    space.announce(0..10);
    space.announce(3..3);
    assert_eq!(source.fetches().len(), 5);
}

#[test]
fn many_wait_for_one_fetch() {
    let (group, source) = (group(8, PATIENT), Pages::new(1, Mode::Hold));
    let space = space(&group, &source, 2);
    space.announce(1..2);
    std::thread::scope(|s| {
        let readers: Vec<_> = (0..4).map(|_| s.spawn(|| read(&space, 1))).collect();
        std::thread::sleep(Duration::from_millis(20));
        assert!(readers.iter().all(|r| !r.is_finished()));
        source.release();
        for reader in readers {
            assert_eq!(reader.join().unwrap(), right(1, 1));
        }
    });
    assert_eq!(source.fetches(), [[1]]);
}

#[test]
fn pinned_pages_are_there_from_the_start() {
    let (group, source) = (group(2, PATIENT), Pages::new(5, Mode::Panic));
    let (first, last) = (source.page(0), source.page(9));
    let pinned = [(0, &first[..]), (9, &last[..]), (9, &last[..])];
    let space = group.space(source.clone(), 10, pinned).unwrap();
    assert_eq!(group.usage().pinned, 2);
    assert!(space.resident(0..1) && space.resident(9..10) && !space.resident(0..10));
    source.become_(Mode::Now);
    // More than the budget: they stay.
    for page in 0..10 {
        assert_eq!(read(&space, page), right(5, page));
    }
    assert!(space.resident(0..1) && space.resident(9..10));
    until("the notes", || group.usage().fetching == 0);
    assert!(source.fetches().iter().all(|f| f != &[0] && f != &[9]));
    let before = source.wiped();
    let there = group.usage().pages;
    drop(space);
    assert_eq!(source.wiped() - before, there + 2);
    assert_eq!(group.usage().pinned, 0);
}

#[test]
fn pinned_pages_have_to_fit() {
    let (group, source) = (group(2, PATIENT), Pages::new(5, Mode::Now));
    let page = source.page(0);
    assert!(group.space(source.clone(), 3, [(3, &page[..])]).is_err());
    let short = [(0, &page[..]), (1, &page[1..])];
    assert!(group.space(source.clone(), 3, short).is_err());
    assert_eq!(group.usage().pinned, 0);
    assert_eq!(read(&space(&group, &source, 3), 1), right(5, 1));
}

#[test]
fn a_reader_asks_by_address() {
    let pager = Pager::get().unwrap();
    let (group, source) = (group(8, PATIENT), Pages::new(2, Mode::Now));
    let space = space(&group, &source, 6);
    let bytes = bytes(&space);
    let file = &bytes[PAGE - 1..3 * PAGE + 1];
    assert_eq!(pager.resident(file), Some(false));
    pager.announce(&[file]);
    assert_eq!(source.fetches(), [[0, 1, 2, 3]]);
    assert_eq!(pager.resident(file), Some(true));
    assert_eq!(pager.resident(&bytes[4 * PAGE - 1..4 * PAGE]), Some(true));
    assert_eq!(pager.resident(&bytes[4 * PAGE - 1..=4 * PAGE]), Some(false));
    // Of one space, of another, of none, and of the first again.
    let (elsewhere, others) = (vec![1u8; 100], Pages::new(3, Mode::Now));
    let other = self::space(&group, &others, 2);
    let theirs = &self::bytes(&other)[PAGE..=PAGE];
    pager.announce(&[
        &bytes[..1],
        theirs,
        &elsewhere,
        &file[..0],
        &bytes[5 * PAGE..],
    ]);
    assert_eq!(source.fetches(), [vec![0, 1, 2, 3], vec![5]]);
    assert_eq!(others.fetches(), [[1]]);
    assert_eq!(pager.resident(&elsewhere), None);
    assert_eq!(pager.resident(&file[..0]), None);
    pager.announce(&[&elsewhere]);
}

#[test]
fn a_reader_asks_by_file() {
    let pager = Pager::get().unwrap();
    let (group, source) = (group(8, PATIENT), Pages::new(2, Mode::Now));
    let space = space(&group, &source, 7);
    // It begins and ends within a page.
    let file = &bytes(&space)[PAGE - 1..5 * PAGE + 1];
    let (last, end) = (file.len() - 1, file.len());
    assert!(pager.announce_in(file, &[]));
    assert!(pager.announce_in(file, &[(5, 0), (end, 3), (usize::MAX, 1)]));
    assert!(source.fetches().is_empty());
    assert!(!pager.announce_in(file, &[(0, 1), (1, PAGE), (PAGE + 1, 1)]));
    assert_eq!(source.fetches(), [[0, 1, 2]], "neighbours together");
    assert!(pager.announce_in(file, &[(0, 1), (1, 2 * PAGE)]));
    // Past the end of the file is not its.
    assert!(!pager.announce_in(file, &[(PAGE, PAGE), (last, usize::MAX)]));
    assert_eq!(source.fetches()[1..], [[5]]);
    assert!(pager.announce_in(file, &[(last, 1)]));
    assert!(!pager.announce_in(file, &[(0, end)]));
    assert_eq!(source.fetches()[2..], [[3, 4]]);
    assert!(!pager.announce_in(&[1], &[(0, 1)]), "nobody's memory");
}

/// More than fits, which goes through at once: none of it pushes out what was asked for with it, in one space or
/// in two.
#[test]
fn an_announcement_takes_no_page_from_itself() {
    let pager = Pager::get().unwrap();
    for spaces in [1, 2] {
        let (group, source) = (group(8, PATIENT), Pages::new(6, Mode::Now));
        let of: Vec<_> = (0..spaces).map(|_| space(&group, &source, 40)).collect();
        // Every other one, the last first.
        let ranges = (0..20).rev().map(|n| (n * 2 * PAGE, 1));
        if let [only] = &of[..] {
            let ranges: Vec<_> = ranges.collect();
            assert!(!pager.announce_in(bytes(only), &ranges));
        } else {
            let in_each = |(at, len)| of.iter().map(move |s| &bytes(s)[at..at + len]);
            pager.announce(&ranges.flat_map(in_each).collect::<Vec<_>>());
        }
        let usage = group.usage();
        // Three quarters of what the group may have.
        assert_eq!((usage.fetched, usage.evicted), (6, 0));
    }
}

/// One line of `/proc/self/smaps` for the mappings that `space` lies in, in the order they lie.
fn smaps(space: &Space, line: &str) -> Vec<String> {
    let at = bytes(space).as_ptr() as usize;
    let end = at + bytes(space).len();
    let mut found = Vec::new();
    let mut inside = false;
    for text in std::fs::read_to_string("/proc/self/smaps").unwrap().lines() {
        let first = text.split(' ').next().unwrap();
        if let Some((from, to)) = first.split_once('-') {
            let hex = |s| usize::from_str_radix(s, 16);
            if let (Ok(from), Ok(to)) = (hex(from), hex(to)) {
                inside = from < end && to > at;
            }
        } else if let Some(rest) = text.strip_prefix(line).filter(|_| inside) {
            found.push(rest.trim().to_string());
        }
    }
    found
}

#[test]
fn pages_are_locked_and_out_of_core_dumps() {
    let (group, source) = (group(3, PATIENT), Pages::new(4, Mode::Now));
    let space = space(&group, &source, 12);
    for page in (0..12).chain(0..12) {
        assert_eq!(read(&space, page), right(4, page));
    }
    assert!(group.usage().evicted > 12);
    let flags = smaps(&space, "VmFlags:");
    // It stays one mapping, or a few: a process may not have many.
    assert!((1..=3).contains(&flags.len()), "{flags:?}");
    for flags in flags {
        let has = |flag| flags.split(' ').any(|f| f == flag);
        assert!(has("lo") && has("dd"), "{flags}");
    }
    let kilobytes = |line| -> usize {
        let number = |s: &String| s.split(' ').next().unwrap().parse::<usize>().unwrap();
        smaps(&space, line).iter().map(number).sum()
    };
    assert_eq!(kilobytes("Rss:"), 3 * PAGE / 1024);
    assert_eq!(kilobytes("Locked:"), 3 * PAGE / 1024);
}

#[test]
fn a_space_of_no_pages_is_refused() {
    let (group, source) = (group(3, PATIENT), Pages::new(4, Mode::Now));
    assert!(group.space(source.clone(), 0, []).is_err());
    let much = usize::MAX / PAGE;
    assert!(group.space(source, much, []).is_err());
}

/// The kernel, left to choose where a page is moved, sometimes makes one mapping of it and of a
/// region that has no page yet, and reports no fault of that any more: then all of it reads as zeros.
#[test]
fn a_failure_in_an_empty_space_leaves_the_others_be() {
    for round in 0..20 {
        let group = group(8, PATIENT);
        let (bad, good) = (Pages::new(3, Mode::Fail), Pages::new(5, Mode::Now));
        let spaces = [&good, &bad, &good, &bad, &good].map(|source| space(&group, source, 4));
        for failed in [1, 3] {
            assert_eq!(read(&spaces[failed], round % 4), [0; 3]);
        }
        bad.become_(Mode::Now);
        let watch = group.watch(&spaces).unwrap();
        for (i, space) in spaces.iter().enumerate() {
            for flags in smaps(space, "VmFlags:") {
                let has = |flag| flags.split(' ').any(|f| f == flag);
                assert!(has("um") && has("lo"), "{i}: {flags}");
            }
            let seed = if i % 2 == 0 { 5 } else { 3 };
            assert_eq!(read(space, 1), right(seed, 1));
        }
        watch.check().unwrap();
    }
}

#[test]
fn what_lies_beside_a_space_is_not_its() {
    let group = group(8, PATIENT);
    let space = space(&group, &Pages::new(3, Mode::Now), 5);
    let pager = Pager::get().unwrap();
    let base = bytes(&space).as_ptr() as usize;
    let page = |at| pager.find(at).map(|(entry, page)| (entry.id, page));
    let (_, last) = page(base + 5 * PAGE - 1).unwrap();
    assert_eq!(last, 4);
    assert_eq!(page(base).unwrap().1, 0);
    assert_eq!(page(base + 5 * PAGE), None);
}
