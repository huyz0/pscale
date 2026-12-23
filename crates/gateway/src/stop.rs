//! Asking a statement to stop: a cancel request, `statement_timeout`, a shutdown. A running query
//! looks between batches, a waiting one is woken.

use std::collections::BTreeMap;
use std::future::{Future, poll_fn};
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::Poll;
use std::time::Duration;

use pscale_exec::interrupt::{Interrupt, Reason};
use pscale_wire::PgError;
use tokio::sync::Notify;

use crate::error::{Failure, Result};

/// One session's request to stop.
#[derive(Debug, Default)]
pub(crate) struct Stop {
    /// What a running query looks at.
    pub(crate) interrupt: Arc<Interrupt>,
    asked: Notify,
}

fn error(reason: Reason) -> Failure {
    let e: Failure = reason.error().into();
    if reason == Reason::Shutdown {
        return PgError::fatal(e.0.code, e.0.message).into();
    }
    e
}

impl Stop {
    pub(crate) fn ask(&self, reason: Reason) {
        self.interrupt.set(reason);
        self.asked.notify_one();
    }

    /// `work`, unless a stop is asked for while it waits. What need not wait is not disturbed.
    /// The caller pins it: given by value it would take its room twice in every future above.
    pub(crate) async fn unless<T, E: Into<Failure>>(
        &self,
        work: Pin<&mut impl Future<Output = std::result::Result<T, E>>>,
    ) -> Result<T> {
        match self.or_stopped(work).await {
            Ok(r) => r.map_err(Into::into),
            Err(reason) => Err(error(reason)),
        }
    }

    /// The same, and why it stopped.
    pub(crate) async fn or_stopped<T>(
        &self,
        mut work: Pin<&mut impl Future<Output = T>>,
    ) -> std::result::Result<T, Reason> {
        let mut asked = pin!(self.asked.notified());
        poll_fn(|cx| {
            if let Poll::Ready(r) = work.as_mut().poll(cx) {
                return Poll::Ready(Ok(r));
            }
            loop {
                if let Some(r) = self.interrupt.get() {
                    return Poll::Ready(Err(r));
                }
                // A permit left from an earlier statement wakes this one for nothing.
                match asked.as_mut().poll(cx) {
                    Poll::Ready(()) => asked.set(self.asked.notified()),
                    Poll::Pending => return Poll::Pending,
                }
            }
        })
        .await
    }
}

/// The deadlines of every running statement with a `statement_timeout`, on the node's clock tick.
#[derive(Debug, Default)]
pub struct Deadlines {
    now: AtomicU64,
    next: AtomicU64,
    /// By time in milliseconds, then by number.
    due: Mutex<BTreeMap<(u64, u64), Arc<Stop>>>,
}

impl Deadlines {
    /// Tells the time, since any fixed start, and stops the statements whose time is over. The
    /// node calls it every few milliseconds: that is how exact a timeout is.
    pub fn tick(&self, now: Duration) {
        let now = u64::try_from(now.as_millis()).unwrap_or(u64::MAX);
        self.now.store(now, Relaxed);
        let mut due = self.due.lock().unwrap_or_else(PoisonError::into_inner);
        while let Some(e) = due.first_entry()
            && e.key().0 <= now
        {
            e.remove().ask(Reason::Timeout);
        }
    }

    /// Stops `stop`'s statement after `timeout`, unless what it returns is dropped first.
    pub(crate) fn arm(self: &Arc<Self>, timeout: Duration, stop: &Arc<Stop>) -> Deadline {
        let after = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        // The last tick was in the past: one more keeps it from ending early.
        let at = self
            .now
            .load(Relaxed)
            .saturating_add(after)
            .saturating_add(1);
        let key = (at, self.next.fetch_add(1, Relaxed));
        let mut due = self.due.lock().unwrap_or_else(PoisonError::into_inner);
        due.insert(key, Arc::clone(stop));
        Deadline {
            of: Arc::clone(self),
            key,
        }
    }
}

/// One statement's deadline.
#[derive(Debug)]
pub(crate) struct Deadline {
    of: Arc<Deadlines>,
    key: (u64, u64),
}

impl Deadline {
    /// Whether its time came.
    pub(crate) fn is_over(&self) -> bool {
        let due = self.of.due.lock().unwrap_or_else(PoisonError::into_inner);
        !due.contains_key(&self.key)
    }
}

impl Drop for Deadline {
    fn drop(&mut self) {
        let mut due = self.of.due.lock().unwrap_or_else(PoisonError::into_inner);
        due.remove(&self.key);
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::task::{Context, Wake};

    use super::*;

    #[derive(Default)]
    struct Woken(AtomicU64);

    impl Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Relaxed);
        }
    }

    /// The helpers of a query wait beside its own thread: one request stops all, each when the one
    /// before it has gone.
    #[test]
    fn everyone_who_waits_is_stopped() {
        let stop = Stop::default();
        let mut waits: Vec<_> = (0..3)
            .map(|_| {
                let work = Box::pin(pending::<()>());
                let wait = Box::pin(async { stop.or_stopped({ work }.as_mut()).await });
                (wait, Arc::<Woken>::default())
            })
            .collect();
        for (wait, woken) in &mut waits {
            let waker = Arc::clone(woken).into();
            let r = wait.as_mut().poll(&mut Context::from_waker(&waker));
            assert!(r.is_pending());
        }
        stop.ask(Reason::Cancel);
        while !waits.is_empty() {
            let next = waits.iter().position(|(_, w)| w.0.load(Relaxed) > 0);
            let (mut wait, woken) = waits.remove(next.expect("someone is woken"));
            let r = wait.as_mut().poll(&mut Context::from_waker(&woken.into()));
            assert_eq!(r, Poll::Ready(Err(Reason::Cancel)));
        }
    }

    #[test]
    fn a_deadline_is_over_when_its_time_came_not_before() {
        let all = Arc::new(Deadlines::default());
        let ms = Duration::from_millis;
        all.tick(ms(100));
        let stop = Arc::<Stop>::default();
        let (soon, later) = (all.arm(ms(10), &stop), all.arm(ms(20), &stop));
        for (now, over) in [
            (110, (false, false)),
            (111, (true, false)),
            (121, (true, true)),
        ] {
            all.tick(ms(now));
            assert_eq!((soon.is_over(), later.is_over()), over, "at {now}");
        }
    }
}
