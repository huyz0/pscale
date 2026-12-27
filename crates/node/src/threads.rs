//! The node's own threads: its clock, and the work on files.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use std::{io, thread};

use pscale_exec::ops::Pool;
use pscale_gateway::{Deadlines, Gateway};
use pscale_store::{Store, StoreError};
use pscale_wire::{Watch, watched};
use tokio::runtime::{Builder, Handle};
use tokio::sync::{Notify, watch};
use tokio::task::block_in_place;

use crate::cores;
use crate::said::Said;

/// A log tick, which is also how exact a `statement_timeout` is.
const TICK: Duration = Duration::from_millis(10);
/// Between two rounds of work on the files.
const MAINTAIN: Duration = Duration::from_secs(1);
/// Between two looks at the open databases, if none is ever closed.
const SWEEP: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct State {
    pub(crate) stop: AtomicBool,
    pub(crate) failed: Mutex<Option<StoreError>>,
    pub(crate) wake: Notify,
    /// True ends the rounds of work on files that run.
    pub(crate) halt: watch::Sender<bool>,
}

impl State {
    fn fail(&self, e: StoreError) {
        lock(&self.failed).get_or_insert(e);
        self.wake.notify_one();
    }
}

/// A thread that panics leaves work undone for ever: the node has stopped then.
struct Watched(Arc<State>);

impl Drop for Watched {
    fn drop(&mut self) {
        if thread::panicking() {
            self.0.fail(StoreError::Stopped);
        }
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sleeps for `time`, but for commits that the clocks let be shown before: `show` does so, `due` says
/// when. However many there are, it ends in time.
fn rest(time: Duration, due: impl Fn() -> Option<Duration>, show: impl Fn()) {
    let start = Instant::now();
    loop {
        let left = time.saturating_sub(start.elapsed());
        if left.is_zero() {
            return;
        }
        match due() {
            Some(d) if d.is_zero() => show(),
            due => thread::park_timeout(due.map_or(left, |d| d.min(left))),
        }
    }
}

/// A thread of its own ticks: a runtime busy with long queries must not stop the clock that ends
/// them.
pub(crate) fn tick(
    store: Store,
    deadlines: Arc<Deadlines>,
    pool: Arc<Pool>,
    state: Arc<State>,
) -> io::Result<JoinHandle<()>> {
    let body = move || {
        let _watched = Watched(Arc::clone(&state));
        let start = Instant::now();
        store.shown_by(thread::current(), cores::sleep);
        cores::exact();
        let elsewhere = cores::online().saturating_sub(pool.cores());
        let load = cores::Load::open();
        while !state.stop.load(Ordering::Relaxed) {
            rest(TICK, || store.shown_in(), || store.show());
            deadlines.tick(start.elapsed());
            pool.observe(load.running(), elsewhere);
            if let Err(e) = store.tick()
                && e == StoreError::Stopped
            {
                state.fail(e);
                return;
            }
        }
    };
    thread::Builder::new()
        .name("pscale-tick".into())
        .spawn(body)
}

/// Has the open databases write what they learned of their indexes, and closes those that nobody uses. One
/// task does for all of them, and asks the object store for nothing.
pub(crate) async fn close_idle(gateway: Arc<Gateway>, state: Arc<State>) {
    let _watched = Watched(state);
    let start = Instant::now();
    let wait = between_sweeps(gateway.settings().close_idle);
    loop {
        tokio::time::sleep(wait).await;
        // Many at once take a while to free.
        block_in_place(|| {
            Handle::current().block_on(async {
                gateway.keep_advice().await;
                gateway.close_idle(start.elapsed()).await;
            });
        });
    }
}

/// `after` is zero if no database is ever closed.
fn between_sweeps(after: Duration) -> Duration {
    match after.is_zero() {
        true => SWEEP,
        false => (after / 12).max(TICK),
    }
}

/// Tells `pool` which threads run sessions.
pub(crate) fn watch(pool: &Arc<Pool>) -> Arc<Watch> {
    let pool = Arc::clone(pool);
    Arc::new(move |begins| if begins { pool.enter() } else { pool.leave() })
}

/// A thread that helps long queries while cores are idle, with the stack a session has.
pub(crate) fn help(pool: Arc<Pool>, rt: Handle, state: Arc<State>) -> io::Result<JoinHandle<()>> {
    let body = move || {
        let _watched = Watched(state);
        let _runtime = rt.enter();
        cores::only_idle();
        pool.run();
    };
    thread::Builder::new()
        .name("pscale-help".into())
        .stack_size(pscale_sql::STACK_BYTES)
        .spawn(body)
}

/// A thread that passes clients on to the nodes that run their sessions, by a runtime of its own. One
/// thread does all of that for a client, and sleeps and wakes once for what many threads would each
/// wake another for: that is most of what relaying costs (OQ-69).
pub(crate) fn pass_on(state: Arc<State>) -> io::Result<(Handle, JoinHandle<()>)> {
    let rt = Builder::new_current_thread().enable_all().build()?;
    let handle = rt.handle().clone();
    let body = move || {
        let mut halt = state.halt.subscribe();
        let _watched = Watched(state);
        let _ = rt.block_on(halt.wait_for(|h| *h));
        // What still waits for others is not waited for.
        rt.shutdown_background();
    };
    let thread = thread::Builder::new()
        .name("pscale-relay".into())
        .spawn(body)?;
    Ok((handle, thread))
}

/// A thread of its own writes files out and merges them: that takes a core for seconds, which no
/// session is to wait for.
pub(crate) fn maintain(
    store: Store,
    rt: Handle,
    state: Arc<State>,
    watch: Arc<Watch>,
) -> io::Result<JoinHandle<()>> {
    let body = move || {
        let _watched = Watched(Arc::clone(&state));
        let (mut said, mut slowed) = (Said::default(), Said::default());
        let mut next = Instant::now();
        while !state.stop.load(Ordering::Relaxed) {
            thread::sleep(TICK);
            if Instant::now() < next {
                continue;
            }
            // Given up when the node stops: a merge may take minutes, and the next process does
            // it again.
            let mut halt = state.halt.subscribe();
            let round = rt.block_on(watched(&*watch, async {
                tokio::select! {
                    r = store.maintain() => r,
                    _ = halt.wait_for(|h| *h) => Ok(()),
                }
            }));
            // A round that fails is tried again.
            if let Err(e) = round {
                said.say(&format!("the object store: {e}"));
            }
            if store.merges_are_late() {
                slowed.say("too many files wait to be merged: commits are slowed down");
            }
            next = Instant::now() + MAINTAIN;
        }
        store.rest();
    };
    thread::Builder::new()
        .name("pscale-files".into())
        .spawn(body)
}

#[cfg(test)]
#[path = "../../store/tests/common/mod.rs"]
mod common;

#[cfg(test)]
mod tests {
    use super::*;

    /// The clock's thread is the one that sees a store stop while no session commits.
    #[test]
    fn a_node_whose_store_stops_has_stopped() {
        common::run(async {
            let disk = common::Disk::default();
            let mut settings = pscale_store::Settings::default();
            settings.log.store.file_bytes = 64 << 10;
            let store = common::open_with(&disk, settings);
            let state = Arc::new(State::default());
            let ticks = {
                let pool = Arc::new(Pool::new(1, |wait| wait()));
                tick(store.clone(), Arc::default(), pool, Arc::clone(&state)).unwrap()
            };
            disk.0.lock().unwrap().full = true;
            let t = common::begin(&store, pscale_txn::Isolation::ReadCommitted);
            t.write(&common::key("a"), Some(&[0; 100_000])).unwrap();
            t.commit().await.unwrap_err();
            ticks.join().unwrap();
            let failed = lock(&state.failed).as_ref().map(ToString::to_string);
            assert_eq!(failed, Some(StoreError::Stopped.to_string()));
        });
    }

    /// The tick comes though there is always one more commit to show.
    #[test]
    fn a_rest_ends_in_time() {
        let time = Duration::from_millis(20);
        let shown = std::cell::Cell::new(0);
        let show = || shown.set(shown.get() + 1);
        let start = Instant::now();
        rest(time, || Some(Duration::ZERO), show);
        assert!(shown.get() > 0 && start.elapsed() >= time);
        // It shows nothing before it is due.
        shown.set(0);
        rest(time, || Some(Duration::from_millis(1)), show);
        rest(time, || None, show);
        assert!(shown.get() == 0 && start.elapsed() >= 3 * time);
    }

    /// The thread sleeps on for a minute, longer than the test may take, if nobody wakes it.
    #[test]
    fn a_commit_wakes_who_shows_it() {
        common::run(async {
            let settings = pscale_store::Settings {
                clock_error: Some(Duration::from_millis(5)),
                ..pscale_store::Settings::default()
            };
            let keys = pscale_store::Keys::new(common::Seeded(pscale_sim::Entropy::new(3)));
            let disk = common::Disk::default();
            let store = Store::open(disk, keys, crate::clock::SystemClock, settings).unwrap();
            let sleeper = store.clone();
            thread::Builder::new()
                .spawn(move || {
                    sleeper.shown_by(thread::current(), |_| panic!("it is not that short"));
                    rest(
                        Duration::from_secs(120),
                        || sleeper.shown_in(),
                        || sleeper.show(),
                    );
                })
                .unwrap();
            for k in 0..3 {
                // It sleeps by then, most likely.
                thread::sleep(Duration::from_millis(20));
                let t = common::begin(&store, pscale_txn::Isolation::ReadCommitted);
                let key = [&(pscale_txn::SPREAD | 7).to_be_bytes()[..], &[k]].concat();
                t.write(&key, Some(b"1")).unwrap();
                t.commit().await.unwrap();
            }
        });
    }

    #[test]
    fn a_node_whose_thread_panics_has_stopped() {
        let state = Arc::new(State::default());
        for panics in [false, true] {
            let watched = Watched(Arc::clone(&state));
            let body = move || {
                let _watched = watched;
                assert!(!panics, "as planned");
            };
            let ended = thread::Builder::new().spawn(body).unwrap().join();
            assert_eq!(ended.is_err(), panics);
            let failed = lock(&state.failed).as_ref().map(ToString::to_string);
            assert_eq!(failed, panics.then(|| StoreError::Stopped.to_string()));
        }
    }
}
