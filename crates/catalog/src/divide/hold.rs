//! The locks of a definition on a table and all its partitions. In Postgres it has the parent's first, which
//! every writer of a partition passed before. Here a writer locks only the partitions that it comes to, so one
//! that is in partition 5 and comes to 2 must not find there a definition that waits for 5.

use pscale_store::Txn;
use pscale_txn::LockMode;

use crate::stored::{TABLES, id_datum};
use crate::{Database, Error};

/// How often a definition gives back what it has before it waits with it.
const ROUNDS: usize = 8;

/// A savepoint that no client knows of. If its future ends early the transaction is as failed as it would be
/// without: what it held before is given up at once and not at the client's next word.
struct Round<'a> {
    txn: &'a Txn,
    before: Option<u32>,
}

impl<'a> Round<'a> {
    fn begin(txn: &'a Txn) -> Result<Self, Error> {
        let before = Some(txn.savepoint()?);
        Ok(Round { txn, before })
    }

    /// Whether the locks since are kept.
    fn end(mut self, kept: bool) -> Result<(), Error> {
        let Some(before) = self.before.take() else {
            return Ok(());
        };
        if !kept {
            self.txn.rollback_to(before)?;
        }
        Ok(self.txn.release(before)?)
    }
}

impl Drop for Round<'_> {
    fn drop(&mut self) {
        if let Some(before) = self.before {
            // If one of these fails there is no transaction left.
            let undone = self.txn.rollback_to(before);
            let _ = undone.and_then(|()| self.txn.release(before));
            let _ = self.txn.fail_statement();
        }
    }
}

impl Database {
    /// [`lock_table`](Self::lock_table) of a table for a definition, and of its partitions: the parent
    /// first, whose lock keeps others from adding or taking away any. Returns the table's group, which may be
    /// another by the time that it has the lock.
    pub(crate) async fn lock_whole(
        &self,
        txn: &Txn,
        (id, mut group): (u32, u64),
        mode: LockMode,
    ) -> Result<u64, Error> {
        if mode == LockMode::Update
            && let Some(p) = self.part(txn, id).await?
        {
            self.lock_table(txn, (p.parent, self.home()), mode).await?;
        }
        loop {
            self.lock_table(txn, (id, group), mode).await?;
            // Who had it may have attached the table, and that may have taken it to another group.
            let now = self.group_of(txn, id).await?;
            if now == group {
                break;
            }
            group = now;
        }
        let mut parts = Vec::new();
        for (part, _) in self.parts_of(txn, id).await? {
            let key = TABLES.key(self.id(), &[id_datum(part)])?;
            parts.push((part, self.group_of(txn, part).await?, key));
        }
        self.lock_together(txn, &parts, mode).await?;
        // In its turn, if it has not all of them by now; and it learns whether its catalog is as new.
        for (part, group, _) in &parts {
            self.lock_table(txn, (*part, *group), mode).await?;
        }
        Ok(group)
    }

    /// Locks all `parts` while it waits for none with a lock of another: what it has of them it gives back
    /// first, and lets who comes later pass. It gives up after some rounds, with no lock.
    async fn lock_together(
        &self,
        txn: &Txn,
        parts: &[(u32, u64, Vec<u8>)],
        mode: LockMode,
    ) -> Result<(), Error> {
        let mut held: Option<usize> = None;
        for _ in 0..ROUNDS {
            let round = Round::begin(txn)?;
            if let Some((_, group, key)) = held.map(|at| &parts[at]) {
                txn.at(*group).await?.lock_object_aside(key, mode).await?;
            }
            held = None;
            for (at, (_, group, key)) in parts.iter().enumerate() {
                if !txn.at(*group).await?.try_lock_object(key, mode).await? {
                    held = Some(at);
                    break;
                }
            }
            round.end(held.is_none())?;
            if held.is_none() {
                return Ok(());
            }
        }
        Ok(())
    }
}
