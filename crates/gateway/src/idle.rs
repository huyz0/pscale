//! Closing the databases that nobody uses (decision OQ-122), so that they take no memory.

use std::future::poll_fn;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use tokio::time::timeout;

use crate::opened::Used;
use crate::search::Keeper;
use crate::service::{Gateway, Open};

impl Used for Open {
    /// A commit or an index that somebody began and left goes on with the keeper, and a helper's part
    /// of a query with the database.
    fn is_used(&self) -> bool {
        let own = 1 + usize::from(self.keeper.is_some());
        let kept = |k: &Arc<Keeper>| Arc::strong_count(k) > 1;
        self.keeper.as_ref().is_some_and(kept) || Arc::strong_count(&self.data) > own
    }

    /// Another leader reads what the log has.
    fn is_settled(&self) -> bool {
        !self.data.has_numbers() || self.data.store().is_over()
    }
}

/// Databases that are settled at once: their commits go to the disk together.
const SETTLED_AT_ONCE: usize = 64;
/// How long all of a group may take: one that can't commit now holds up no other, and the next sweep goes on.
const SETTLE: Duration = Duration::from_secs(5);

/// Settles each of `some`. One that fails loses the numbers that it had ahead, as after a crash.
async fn settle(some: &[Arc<Open>]) {
    let one = |open: &Arc<Open>| {
        let data = Arc::clone(&open.data);
        Box::pin(async move { data.give_back_numbers().await.is_ok() })
    };
    let mut all: Vec<_> = some.iter().map(one).collect();
    let done = poll_fn(|cx| {
        all.retain_mut(|f| f.as_mut().poll(cx).is_pending());
        match all.is_empty() {
            true => Poll::Ready(()),
            false => Poll::Pending,
        }
    });
    done.await;
}

impl Gateway {
    /// Closes the databases that nobody has used for [`Settings::close_idle`](crate::Settings::close_idle): how many. The node calls it again and
    /// again, with the time since any fixed start; one is closed by the second call after its time.
    /// That time says when a database is closed, not that it may be: one in use never is. First a commit
    /// gives the numbers back that its sequences are ahead.
    pub async fn close_idle(&self, now: Duration) -> usize {
        let after = self.settings().close_idle;
        if after.is_zero() {
            return 0;
        }
        let mut closed = 0;
        for tenure in self.tenures().collect::<Vec<_>>() {
            let (at_once, unsettled) = tenure.open.close_idle(now, after);
            closed += at_once;
            if unsettled.is_empty() {
                continue;
            }
            let all = async {
                for some in unsettled.chunks(SETTLED_AT_ONCE) {
                    settle(some).await;
                }
            };
            let _ = timeout(SETTLE, all).await;
            drop(unsettled);
            closed += tenure.open.close_idle(now, after).0;
        }
        if closed > 0 {
            self.definitions().sweep();
        }
        closed
    }

    /// How many databases are open.
    pub fn open_databases(&self) -> usize {
        self.tenures().map(|t| t.open.len()).sum()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use pscale_sim::{Clock, SimTime};
    use pscale_wire::startup::Startup;
    use pscale_wire::{CancelFlag, Service};

    use super::*;
    use crate::Settings;
    use crate::service::Randoms;
    use crate::source::tests::common;

    struct Still;

    impl Clock for Still {
        fn now(&self) -> SimTime {
            SimTime::from_nanos(1_706_788_800_000_000_000)
        }
    }

    /// AC-741: a part of a query that a helper has not let go of yet has the database only.
    #[test]
    fn whoever_has_the_data_keeps_a_database_open() {
        common::run(async {
            let store = common::open(&common::Disk::default());
            let random: Randoms = || Box::new(pscale_wire::testkit::CountingRandom(0));
            let g = Gateway::new(
                store,
                Still,
                BTreeMap::new(),
                [7; 32],
                random,
                Settings::default(),
            );
            g.databases().ensure_here("d").await.unwrap();
            let startup = Startup {
                database: "d".into(),
                ..Startup::default()
            };
            let session = g.open(&startup, 1, CancelFlag::new()).await.unwrap();
            let data = Arc::clone(&session.db.data);
            drop(session);
            let sweep = async |s| g.close_idle(Duration::from_secs(s)).await;
            assert_eq!(
                (sweep(0).await, sweep(100).await, g.open_databases()),
                (0, 0, 1)
            );
            drop(data);
            assert_eq!(
                (sweep(200).await, sweep(259).await, sweep(260).await),
                (0, 0, 1)
            );
            assert_eq!(g.open_databases(), 0);
        });
    }
}
