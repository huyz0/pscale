//! What the kernel does only when it is out of something.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::sys::Region;
use crate::{Fill, PAGE, PageError, Pager, Settings, Source, Space};

struct Full;

impl Source for Full {
    fn fetch(&self, pages: Vec<Fill>) {
        pages.into_iter().for_each(|fill| fill.put(&vec![7; PAGE]));
    }

    fn wipe(&self, page: &mut [u8]) {
        page.fill(0);
    }
}

fn group() -> crate::Group {
    let settings = Settings {
        limit: Duration::from_secs(20),
        retry: Duration::ZERO,
        locked: false,
    };
    Pager::get().unwrap().group(2, settings)
}

#[allow(unsafe_code)]
fn first(space: &Space, page: usize) -> u8 {
    // SAFETY: one byte, which is compared.
    let bytes = unsafe { space.bytes() };
    bytes[page * PAGE]
}

/// As after a move that failed: nothing leaves this region any more.
fn lose_exit(group: &crate::Group) {
    for member in group.0.lock().members.values() {
        *member.region.exit.lock().unwrap() = None;
    }
}

#[test]
fn a_page_that_cannot_leave_closes_the_group() {
    let group = group();
    let space = group.space(Arc::new(Full), 4, []).unwrap();
    let watch = group.watch([&space]).unwrap();
    assert_eq!([first(&space, 0), first(&space, 1)], [7, 7]);
    lose_exit(&group);
    // There is no room, and none can be made. The pages are wiped where they are.
    assert_eq!(first(&space, 2), 0);
    // Not before the lock is free again.
    assert_eq!((group.usage().pages, group.usage().fetching), (0, 0));
    for page in [0, 1, 3] {
        assert_eq!(first(&space, page), 0);
    }
    let why = watch.check().unwrap_err().to_string();
    assert_eq!(why, "no place to move a page to");
}

#[test]
fn zeros_that_cannot_leave_close_the_group() {
    for lost in [true, false] {
        zeros_that_do_not_leave(lost);
    }
}

fn zeros_that_do_not_leave(lost: bool) {
    let group = group();
    let space = group.space(Arc::new(Full), 4, []).unwrap();
    group.0.lock().members.values_mut().for_each(|member| {
        member.fail(Instant::now(), &PageError::new("a test"));
    });
    assert_eq!(first(&space, 1), 0);
    if lost {
        lose_exit(&group);
    } else {
        refuse(&group);
    }
    assert!(group.watch([&space]).is_err());
    assert!(group.watch([]).is_err());
    // A search from before reads on, and is answered.
    assert_eq!(first(&space, 1), 0);
}

/// The next page to leave does so, and loses the way out for all others.
fn refuse(group: &crate::Group) {
    for member in group.0.lock().members.values() {
        member.region.refuse.store(true, Ordering::Relaxed);
    }
}

/// The page went, but its way out is lost with it: it is not looked for where it was.
#[test]
fn a_page_that_was_the_last_to_leave_closes_the_group() {
    let group = group();
    let space = group.space(Arc::new(Full), 4, []).unwrap();
    let watch = group.watch([&space]).unwrap();
    assert_eq!([first(&space, 0), first(&space, 1)], [7, 7]);
    refuse(&group);
    assert_eq!(first(&space, 2), 0);
    assert_eq!((group.usage().pages, group.usage().fetching), (0, 0));
    assert_eq!([first(&space, 0), first(&space, 1)], [0, 0]);
    assert_eq!(watch.check().unwrap_err().to_string(), "refused");
}

/// Part of a page is there: the rest gets zeros, without waiting for ever, and then all of it does.
#[test]
fn a_page_that_is_there_in_part_is_filled_up() {
    let pager = Pager::get().unwrap();
    let region = Region::new(&pager.faults, 2, false).unwrap();
    region.put(&pager.faults, 0, &vec![7; PAGE]).unwrap();
    assert!(region.put(&pager.faults, 0, &vec![8; PAGE]).is_err());
    region.put_zeros(&pager.faults, 0).unwrap();
    assert!(region.bytes()[..PAGE].iter().all(|b| *b == 7));
    region.blank(0);
    assert!(region.bytes()[..PAGE].iter().all(|b| *b == 0));
}

/// A page that the kernel refuses to put there, here because one is there already, is a failed read.
/// What is there of it goes, or if nothing can go, everything is wiped and the group closed.
#[test]
fn a_page_that_cannot_be_put_there_has_failed() {
    for lost in [false, true] {
        let group = group();
        let space = group.space(Arc::new(Full), 4, []).unwrap();
        let watch = group.watch([&space]).unwrap();
        for member in group.0.lock().members.values() {
            let put = member.region.put(&group.0.pager.faults, 1, &vec![8; PAGE]);
            put.unwrap();
        }
        if lost {
            lose_exit(&group);
        }
        space.announce(1..2);
        assert!(watch.check().is_err());
        assert_eq!(first(&space, 1), 0);
        assert_eq!((group.usage().pages, group.usage().fetching), (0, 0));
        let again = group.watch([&space]);
        assert_eq!(again.is_err(), lost);
        let seven = first(&space, 1);
        assert_eq!(seven, if lost { 0 } else { 7 });
    }
}
