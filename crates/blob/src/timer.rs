//! Time for retries, timeouts, hedging and budgets, behind a trait the simulator replaces.
//!
//! [`VirtualTime`] is the deterministic implementation: time stands still until every future
//! is blocked on a sleep, then jumps to the earliest deadline. [`block_on`] drives one future
//! that way, so a test of hedging or backoff runs in microseconds and gives the same answer on
//! every run.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use futures_util::future::BoxFuture;
use pscale_sim::SimTime;

/// A monotonic clock that can also sleep.
pub trait Timer: Send + Sync + 'static {
    /// Now, monotonic.
    fn now(&self) -> SimTime;
    /// A future that completes `d` after now.
    fn sleep(&self, d: Duration) -> BoxFuture<'static, ()>;
}

#[derive(Default)]
struct Inner {
    now: u64,
    seq: u64,
    sleepers: BTreeMap<(u64, u64), Waker>,
}

/// Virtual time: deterministic, advanced only by [`block_on`] or [`VirtualTime::advance`].
#[derive(Clone, Default)]
pub struct VirtualTime(Arc<Mutex<Inner>>);

impl VirtualTime {
    /// Time zero, no sleepers.
    pub fn new() -> Self {
        Self::default()
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Move time forward by `d`, waking every sleeper whose deadline has come.
    pub fn advance(&self, d: Duration) {
        let mut inner = self.inner();
        inner.now = inner.now.saturating_add(nanos(d));
        let now = inner.now;
        Self::wake_due(&mut inner, now);
    }

    fn wake_due(inner: &mut Inner, now: u64) {
        while let Some(entry) = inner.sleepers.first_entry() {
            if entry.key().0 > now {
                break;
            }
            entry.remove().wake();
        }
    }

    /// Jump to the earliest sleeper's deadline and wake it; false when nobody sleeps.
    fn jump(&self) -> bool {
        let mut inner = self.inner();
        let Some((&(deadline, _), _)) = inner.sleepers.first_key_value() else {
            return false;
        };
        inner.now = inner.now.max(deadline);
        let now = inner.now;
        Self::wake_due(&mut inner, now);
        true
    }
}

fn nanos(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

impl Timer for VirtualTime {
    fn now(&self) -> SimTime {
        SimTime::from_nanos(self.inner().now)
    }

    fn sleep(&self, d: Duration) -> BoxFuture<'static, ()> {
        let deadline = self.inner().now.saturating_add(nanos(d));
        Box::pin(Sleep {
            time: self.clone(),
            deadline,
            key: None,
        })
    }
}

struct Sleep {
    time: VirtualTime,
    deadline: u64,
    key: Option<(u64, u64)>,
}

impl Future for Sleep {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let time = self.time.clone();
        let mut inner = time.inner();
        if inner.now >= self.deadline {
            if let Some(key) = self.key.take() {
                inner.sleepers.remove(&key);
            }
            return Poll::Ready(());
        }
        let key = match self.key {
            Some(key) => key,
            None => {
                inner.seq += 1;
                let key = (self.deadline, inner.seq);
                self.key = Some(key);
                key
            }
        };
        inner.sleepers.insert(key, cx.waker().clone());
        Poll::Pending
    }
}

impl Drop for Sleep {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            self.time.inner().sleepers.remove(&key);
        }
    }
}

struct Flag(AtomicBool);

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Release);
    }
}

/// How long, in milliseconds of real time, [`block_on`] waits for another thread.
const PATIENCE: u32 = 3_000;

/// Drive `fut` to completion on virtual time: poll it, and whenever it is blocked with nothing
/// woken, jump time to the earliest sleeper.
///
/// `fut` may wait for what another thread is at, such as a read that both want: where nobody
/// sleeps, that thread gets some seconds of real time.
///
/// # Panics
///
/// When `fut` stays blocked, nothing has woken it and nobody sleeps: a deadlock that real time
/// would hang on.
pub fn block_on<F: Future>(time: &VirtualTime, fut: F) -> F::Output {
    let flag = Arc::new(Flag(AtomicBool::new(true)));
    let waker = Waker::from(flag.clone());
    let mut cx = Context::from_waker(&waker);
    let mut fut = std::pin::pin!(fut);
    let mut waited = 0;
    loop {
        if flag.0.swap(false, Ordering::AcqRel) {
            waited = 0;
            if let Poll::Ready(out) = fut.as_mut().poll(&mut cx) {
                return out;
            }
            continue;
        }
        if !time.jump() {
            assert!(
                waited < PATIENCE,
                "block_on: the future is blocked and nothing sleeps"
            );
            waited += 1;
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::future::{Either, select};

    #[test]
    fn sleeps_complete_in_deadline_order_without_real_waiting() {
        let time = VirtualTime::new();
        let order = Arc::new(Mutex::new(Vec::new()));
        let run = |ms: u64, tag: &'static str| {
            let time = time.clone();
            let order = order.clone();
            async move {
                time.sleep(Duration::from_millis(ms)).await;
                order
                    .lock()
                    .unwrap()
                    .push((tag, time.now().as_nanos() / 1_000_000));
            }
        };
        block_on(
            &time,
            futures_util::future::join3(run(30, "c"), run(10, "a"), run(20, "b")),
        );
        assert_eq!(*order.lock().unwrap(), [("a", 10), ("b", 20), ("c", 30)]);
        assert_eq!(time.now().as_nanos(), 30_000_000);
    }

    #[test]
    fn a_dropped_sleep_leaves_no_sleeper() {
        let time = VirtualTime::new();
        let out = block_on(&time, async {
            match select(
                time.sleep(Duration::from_millis(5)),
                time.sleep(Duration::from_secs(5)),
            )
            .await
            {
                Either::Left(_) => "short",
                Either::Right(_) => "long",
            }
        });
        assert_eq!(out, "short");
        assert!(time.inner().sleepers.is_empty());
        assert_eq!(time.now().as_nanos(), 5_000_000);
    }

    #[test]
    fn advance_wakes_due_sleepers_and_zero_sleep_is_ready() {
        let time = VirtualTime::new();
        block_on(&time, time.sleep(Duration::ZERO));
        assert_eq!(time.now(), SimTime::ZERO);
        time.advance(Duration::from_millis(7));
        assert_eq!(time.now().as_nanos(), 7_000_000);
        time.advance(Duration::MAX);
        assert_eq!(time.now().as_nanos(), u64::MAX);
    }

    #[test]
    #[should_panic(expected = "nothing sleeps")]
    fn a_deadlock_panics_instead_of_hanging() {
        let time = VirtualTime::new();
        block_on(&time, futures_util::future::pending::<()>());
    }
}
