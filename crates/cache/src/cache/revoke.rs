//! Revocation: dropping a database's plaintext from the cache when its keys go.

use std::time::Duration;

use super::Cache;
use crate::pages::{Grant, RevokeReport};

impl Cache {
    /// Leave to keep plaintext of `db` in [`Span`](crate::Span)s until it is revoked.
    pub fn grant(&self, db: u64) -> Grant {
        Grant::new(self.0.pages.begin(db))
    }

    /// Revoke database `db`: decodes of it that began before now fail with `Revoked` and keep
    /// nothing, every decoded entry of it leaves RAM, and pages no reader holds are zeroed
    /// before this returns. Pages readers still hold are zeroed when the last one drops them;
    /// the report counts them, and [`Cache::wait_unpinned`] waits for them.
    pub fn revoke(&self, db: u64) -> RevokeReport {
        let generation = self.0.pages.bump(db);
        // Idle decoders' workspaces hold the literals of the last block they decoded.
        self.0.pages.drop_kept(db);
        let unlinked = self.0.ram.unlink(db);
        drop(unlinked.bodies);
        RevokeReport {
            db,
            generation,
            unlinked_entries: unlinked.entries,
            unlinked_bytes: unlinked.bytes,
            pinned: self.0.pages.pinned(db, generation),
        }
    }

    /// Wait at most `budget` for the pages `revoked` left held to be dropped (and so zeroed),
    /// checking every millisecond on the client's clock. Returns how many are still held.
    pub async fn wait_unpinned(&self, revoked: &RevokeReport, budget: Duration) -> u64 {
        let timer = self.0.blob.timer();
        let start = timer.now();
        loop {
            let pinned = self.0.pages.pinned(revoked.db, revoked.generation);
            let waited = timer.now().since(start);
            if pinned == 0 || waited >= budget {
                return pinned;
            }
            timer
                .sleep((budget - waited).min(Duration::from_millis(1)))
                .await;
        }
    }

    /// Whether the managed pages are locked in RAM.
    pub fn pages_locked(&self) -> bool {
        self.0.pages.locked()
    }

    /// Whether what holds a database's plaintext in memory of its own beside the managed pages must
    /// lock it too. Where it need not, it had better not: the kernel counts all of it at once
    /// towards what the process may lock.
    pub fn must_lock(&self) -> bool {
        self.0.pages.must_lock()
    }
}

impl Drop for super::Inner {
    /// The kept workspaces hold handles on the pages they live in: without this the arena
    /// would outlive the cache, and they would never be zeroed.
    fn drop(&mut self) {
        self.pages.clear_kept();
    }
}
