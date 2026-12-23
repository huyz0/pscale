//! Who counts the threads at work is told of each, and of its end.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::task::{Context, Poll, Waker};
use std::{future, panic, pin};

use pscale_wire::watched;

#[test]
fn a_turn_ends_with_the_poll_whatever_it_comes_to() {
    static AT_WORK: AtomicUsize = AtomicUsize::new(0);
    static TURNS: AtomicUsize = AtomicUsize::new(0);
    let (at, all) = (&AT_WORK, &TURNS);
    let watch = move |begins: bool| {
        if begins {
            at.fetch_add(1, SeqCst);
            all.fetch_add(1, SeqCst);
        } else {
            at.fetch_sub(1, SeqCst);
        }
    };
    let mut cx = Context::from_waker(Waker::noop());
    let mut polls = 0;
    let work = future::poll_fn(|_| {
        assert_eq!(at.load(SeqCst), 1);
        polls += 1;
        match polls {
            3 => panic!("the third"),
            _ => Poll::<()>::Pending,
        }
    });
    let mut work = pin::pin!(watched(&watch, work));
    for turn in 1..=2 {
        assert!(work.as_mut().poll(&mut cx).is_pending());
        assert_eq!((at.load(SeqCst), all.load(SeqCst)), (0, turn));
    }
    let end = panic::catch_unwind(panic::AssertUnwindSafe(|| work.as_mut().poll(&mut cx)));
    assert!(end.is_err());
    assert_eq!((at.load(SeqCst), all.load(SeqCst)), (0, 3));
}
