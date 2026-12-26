//! The locks of a definition on a table and all its partitions. In Postgres it has the parent's first, which
//! every writer of a partition passed before. Here a writer locks only the partitions that it comes to, so one
//! that is in partition 5 and comes to 2 must not find there a definition that waits for 5.

use pscale_store::{ROUNDS, Round, Txn};
use pscale_txn::LockMode;

use crate::stored::{TABLES, id_datum};
use crate::{Database, Error};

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
        // Who wrote its rows and is over here may not be over yet where the other copies are.
        for other in self.groups_of(txn, id).await? {
            if other != group {
                self.lock_table(txn, (id, other), mode).await?;
            }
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
