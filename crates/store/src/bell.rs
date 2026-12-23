//! What wakes a transaction's threads.

use std::pin::pin;

use tokio::sync::Notify;

/// Rung when what a transaction waits for may be there. One thread waits for a lock or a commit
/// of its own, and hears a ring from before it listened; any number read, and wait for others'
/// commits.
#[derive(Debug, Default)]
pub(crate) struct Bell {
    one: Notify,
    all: Notify,
}

impl Bell {
    pub(crate) fn ring(&self) {
        self.one.notify_one();
        self.all.notify_waiters();
    }

    /// Waits as the only one, for a ring since the last wait.
    pub(crate) async fn heard(&self) {
        self.one.notified().await;
    }

    /// Tries `attempt` again after each ring, beside others that do, until it gives something.
    pub(crate) async fn until<T, E>(
        &self,
        mut attempt: impl FnMut() -> Result<Option<T>, E>,
    ) -> Result<T, E> {
        loop {
            let mut rung = pin!(self.all.notified());
            // From here on no ring is missed, one during the attempt neither.
            rung.as_mut().enable();
            if let Some(v) = attempt()? {
                return Ok(v);
            }
            rung.await;
        }
    }
}
