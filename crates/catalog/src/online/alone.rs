//! Large steps of a build while nobody writes the table: its writers are kept out for one, as `CREATE INDEX`
//! keeps them out for all of it, so no row is locked and the entries go in sorted.

use std::ops::Bound;
use std::time::Duration;

use pscale_sql::SqlState;
use pscale_store::{Chunk, StoreError, blocking};
use pscale_txn::LockMode;
use tokio::time::Instant;

use super::{Batch, Built, index_of, quickly};
use crate::build::{Builder, Entries, write};
use crate::key;
use crate::numbers::commit;
use crate::{Building, Database, Error};

/// How many rows a step takes, first and at most: the most take some 50 ms. It doubles while nobody comes between.
const ROWS: (usize, usize) = (4 << 10, 64 << 10);

/// After so many bytes of rows, or so much time, a step takes no more: what is left of the time is for writing
/// the entries.
const BYTES: usize = 8 << 20;
const READS: Duration = Duration::from_millis(80);

/// How many small steps are taken after a large one failed, as the next one would.
const SMALL: usize = 16;

/// Rows whose entries are written before late merges are waited for, as a commit waits for them.
const OWED: usize = 16 << 10;
const WAIT: Duration = Duration::from_millis(100);

/// How large the next step is.
pub(super) struct Pace {
    rows: usize,
    /// How many small steps come first.
    small: usize,
    /// Rows whose entries no merge was waited for yet.
    owed: usize,
    /// [`READS`], but for a test.
    reads: Duration,
}

impl Pace {
    pub(super) fn new() -> Pace {
        Pace {
            rows: ROWS.0,
            small: 0,
            owed: 0,
            reads: READS,
        }
    }

    /// A small step was done, with `rows` rows.
    pub(super) fn done(&mut self, rows: usize) {
        self.owed += rows;
        self.rows = ROWS.0;
        self.small = self.small.saturating_sub(1);
    }

    /// A large one was.
    fn done_alone(&mut self, rows: usize) {
        self.owed += rows;
        if rows >= self.rows {
            self.rows = ROWS.1.min(self.rows * 2);
        }
    }

    /// Whether a large step that has read so much for so long reads more. It reads something however late it is.
    fn goes_on(&self, (rows, bytes): (usize, usize), took: Duration) -> bool {
        rows == 0 || rows < self.rows && bytes < BYTES && took < self.reads
    }

    /// Small steps are next.
    pub(super) fn small(&mut self) {
        self.small = self.small.max(SMALL);
    }
}

impl Database {
    /// Lets merges that are late where the table is catch up, as others have to that write as much. Nothing is
    /// locked meanwhile, and no snapshot is kept.
    pub(super) async fn let_merge(&self, built: Built, pace: &mut Pace) -> Result<(), Error> {
        while pace.owed >= OWED {
            let late = {
                let txn = self.begin_online(None)?;
                let group = self.group_of(&txn, built.table).await?;
                txn.at(group).await?.merges_are_late().await?
            };
            if !late {
                pace.owed %= OWED;
                return Ok(());
            }
            tokio::time::sleep(WAIT).await;
            pace.owed -= OWED;
        }
        Ok(())
    }

    /// Gives rows behind the key `after` their entries if nobody writes the table now. None if somebody does,
    /// or small steps are to come first. A unique index has those alone: whether another row has the same key
    /// has to be looked up.
    pub(super) async fn fill_alone(
        &self,
        built: Built,
        after: Option<&[u8]>,
        (by, left, pace): (Building<'_>, Option<Duration>, &mut Pace),
    ) -> Result<Option<Batch>, Error> {
        if pace.small > 0 {
            return Ok(None);
        }
        let txn = self.begin_online(left)?;
        let group = self.group_of(&txn, built.table).await?;
        let at = txn.at(group).await?;
        let lock = self.lock_key_of(built.table);
        if !at.try_lock_object(&lock, LockMode::NoKeyUpdate).await? {
            return Ok(None);
        }
        let done = quickly(async {
            let since = Instant::now();
            let table = self.unready(&txn, built).await?;
            let index = index_of(&table, built)?;
            if index.unique {
                return Ok(Err(usize::MAX));
            }
            let mut prefix = Vec::with_capacity(key::PREFIX);
            key::begin(&mut prefix, self.id(), table.def.id, built.heap);
            let (start, end) = key::all(&prefix);
            let end = end.as_ref().map(|k| &**k);
            let mut last = after.map(<[u8]>::to_vec);
            let view = txn.view()?;
            let mut builder = Builder::new(self.id(), &table, index)?;
            let mut entries = Entries::new(by.memory.reservation());
            let mut chunk = Chunk::new();
            let (mut rows, mut bytes, mut more) = (0, 0, true);
            while more && pace.goes_on((rows, bytes), since.elapsed()) {
                let start = match &last {
                    Some(k) => Bound::Excluded(&**k),
                    None => start.as_ref().map(|k| &**k),
                };
                at.scan(view, start, end, &mut chunk).await?;
                let (done, made) = blocking(|| builder.entries(&chunk, 0, &mut entries));
                match made {
                    // Small steps sort nothing.
                    Err(Error::Sql(e)) if e.code == SqlState::OUT_OF_MEMORY => {
                        return Ok(Err(SMALL));
                    }
                    made => made?,
                }
                more = done < chunk.len() || chunk.more();
                rows += done;
                bytes += chunk.bytes();
                if done > 0 {
                    last = Some(chunk.row(done - 1).0.to_vec());
                }
                if done < chunk.len() {
                    break;
                }
            }
            // Without a last row it would pass for the end of the table.
            if more && last.is_none() {
                return Ok(Err(1));
            }
            blocking(|| entries.sort());
            write(&at, view, &entries).await?;
            let last = last.filter(|_| more);
            let left = Vec::new();
            Ok(Ok((Batch { last, left }, rows)))
        });
        match done.await {
            Ok(Ok((batch, rows))) => {
                commit(&txn).await?;
                pace.done_alone(rows);
                Ok(Some(batch))
            }
            // What is too much for a large step is done in small ones.
            Ok(Err(small)) => {
                pace.small = small;
                Ok(None)
            }
            Err(Error::Store(StoreError::LockTimeout)) => {
                pace.small();
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
#[path = "alone_tests.rs"]
mod tests;
