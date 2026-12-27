//! Writing what the open databases learned, from time to time.

use std::future::poll_fn;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use tokio::time::timeout;

use crate::service::{Gateway, Open};

/// Databases whose notes are written at once: their commits go to the disk together.
const AT_ONCE: usize = 64;
/// How long all of a group may take. What is not written then is due the next time.
const WRITTEN: Duration = Duration::from_secs(5);

impl Open {
    /// Writes what is due, on day `today`: whether it wrote anything.
    async fn note(&self, today: i64) -> bool {
        let catalog = self.data.cached();
        let due = self.advice.due(|id| catalog.by_id(id).is_some());
        let mut notes = super::Advice::notes(&due);
        let indexes = || {
            let parts = catalog.index_parts().collect();
            (catalog.plain_indexes().collect(), parts)
        };
        let uses = self.advice.uses.look(today, catalog.committed(), indexes);
        let is_used = uses.is_some();
        notes.extend(uses);
        if notes.is_empty() {
            return false;
        }
        // Given up half way, it is due again.
        self.advice.wrote_down(&due, false);
        let done = self.data.write_notes(&notes).await.is_ok();
        self.advice.wrote_down(&due, done);
        if is_used && done {
            self.advice.uses.wrote_down();
        }
        done
    }
}

impl Gateway {
    /// Writes what the open databases learned of their indexes and have to keep: how many wrote something.
    /// The node calls it again and again; one that nobody uses writes nothing.
    pub async fn keep_advice(&self) -> usize {
        let today = self.today();
        let mut wrote = 0;
        for tenure in self.tenures().collect::<Vec<_>>() {
            if tenure.store.is_over() {
                continue;
            }
            let some = tenure.open.those(|o| o.advice.has_news());
            let all = async {
                for some in some.chunks(AT_ONCE) {
                    wrote += together(some, today).await;
                }
            };
            let _ = timeout(WRITTEN, all).await;
        }
        wrote
    }
}

async fn together(some: &[Arc<Open>], today: i64) -> usize {
    let mut all: Vec<_> = some.iter().map(|o| Box::pin(o.note(today))).collect();
    let mut wrote = 0;
    let done = poll_fn(|cx| {
        all.retain_mut(|f| match f.as_mut().poll(cx) {
            Poll::Ready(w) => {
                wrote += usize::from(w);
                false
            }
            Poll::Pending => true,
        });
        match all.is_empty() {
            true => Poll::Ready(()),
            false => Poll::Pending,
        }
    });
    done.await;
    wrote
}
