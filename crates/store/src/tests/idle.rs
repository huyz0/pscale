//! Who sleeps for the clocks when it lets go of the store's lock.

use std::sync::mpsc::channel;
use std::task::{Context, Waker};
use std::thread;

use super::*;
use crate::locked::Locked;

const DUE: Option<Timestamp> = Some(Timestamp::from_u64(1));

/// A thread does so only if it has nothing else to do: not on its way to the disk, not when it left a
/// write to a task or woke one, which may wait for this very thread.
#[test]
fn only_an_idle_thread_sleeps_for_the_clocks() {
    common::run(async {
        let settings = Settings {
            clock_error: Some(Duration::ZERO),
            ..Settings::default()
        };
        let s = common::open_with(&common::Disk::default(), settings);
        let (tell, told) = channel();
        s.shown_by(thread::current(), move |_| tell.send(()).unwrap());
        let sleeps = |then: &dyn Fn(Locked<'_>)| {
            s.show();
            let mut g = s.lock();
            g.shows = DUE;
            then(g);
            let mut g = s.lock();
            (g.flushing, g.io.sync) = (false, false);
            told.try_iter().count()
        };
        assert_eq!(sleeps(&|g| g.rest()), 1);
        assert_eq!(sleeps(&|g| drop(g)), 0);
        let flushing = |mut g: Locked<'_>| {
            g.flushing = true;
            g.rest();
        };
        assert_eq!(sleeps(&flushing), 0);
        let staged = |mut g: Locked<'_>| {
            g.io.sync = true;
            g.rest();
        };
        assert_eq!(sleeps(&staged), 0);
        let session = common::begin(&s, ReadCommitted);
        let woke = |mut g: Locked<'_>| {
            // As when it begins to lead: whoever waits asks again.
            g.groups[0].serving = None;
            g.settle(0);
            g.shows = DUE;
            g.rest();
        };
        assert_eq!(sleeps(&woke), 0);
        assert_eq!(sleeps(&|g| g.rest()), 1);
        session.write(&common::key("a"), Some(b"1")).unwrap();
        let window = |mut g: Locked<'_>| {
            g.of(0, |r, node, host| r.commit(session.id(), node, host))
                .unwrap();
            assert!(g.node.has_open_window() && !g.io.sync);
            g.rest();
        };
        assert_eq!(sleeps(&window), 0);
        // What was woken before a flush may still wait after it, which wakes nobody itself here.
        let gone = common::begin(&s, ReadCommitted);
        gone.write(&common::key("b"), Some(b"1")).unwrap();
        let flushed = |mut g: Locked<'_>| {
            g.of(0, |r, node, host| r.commit(gone.id(), node, host))
                .unwrap();
            g.groups[0].sessions.clear();
            g.woke = true;
            let mut g = s.write(g);
            assert!(!g.io.sync);
            g.shows = DUE;
            g.rest();
        };
        assert_eq!(sleeps(&flushed), 0);
    });
}

/// Who hears from another node sleeps for as long as a quick flush may take, and shows the commit then. What
/// came meanwhile is left to the thread: it does not go on for others. Nor does it sleep for more than that,
/// and a session never does: it may be asked to write the next flush.
#[test]
fn a_reader_sleeps_a_short_wait_for_the_clocks() {
    common::run(async {
        for (error, sleeps, gone) in [(80, 1, false), (80, 1, true), (3_000, 0, false)] {
            let error = Duration::from_micros(error);
            let settings = Settings {
                clock_error: Some(error),
                ..Settings::default()
            };
            let clock = common::Steps::default();
            let s = common::open_at(&common::Disk::default(), settings, clock.clone());
            let begun = |k: u8| {
                let key = [&(pscale_txn::SPREAD | 7).to_be_bytes()[..], &[k]].concat();
                let t = common::begin(&s, ReadCommitted);
                t.write(&key, Some(b"1")).unwrap();
                Box::pin(async move { t.commit().await })
            };
            let mut cx = Context::from_waker(Waker::noop());
            let (tell, told) = channel();
            let (steps, store) = (clock.clone(), s.clone());
            let later = std::sync::Mutex::new(Some(begun(2)));
            let sleep = move |time| {
                tell.send(time).unwrap();
                steps.jump(time / 2);
                if gone {
                    // Then to show its commit wakes nobody.
                    store.lock().groups[0].sessions.clear();
                }
                if let Some(mut other) = later.lock().unwrap().take() {
                    let mut cx = Context::from_waker(Waker::noop());
                    assert!(other.as_mut().poll(&mut cx).is_pending());
                    std::mem::forget(other);
                }
                steps.jump(time - time / 2);
            };
            s.shown_by(thread::current(), sleep);
            let mut commit = begun(1);
            assert!(commit.as_mut().poll(&mut cx).is_pending());
            assert_eq!(told.try_iter().count(), 0);
            // As if the reader's message had settled it.
            s.all.due.forget();
            s.call(s.lock(), |_, _| ());
            let slept: Vec<_> = told.try_iter().collect();
            assert_eq!(slept.len(), sleeps);
            assert!(slept.iter().all(|t| !t.is_zero() && *t <= 2 * error));
            // Whoever slept has shown it, so that one is left either way.
            assert_eq!(s.lock().groups[0].committing.len(), 1);
            let told = !gone && sleeps == 1;
            assert_eq!(commit.as_mut().poll(&mut cx).is_ready(), told);
            // The other's, or this one's: the thread is to show it.
            assert!(s.shown_in().is_some());
        }
    });
}
