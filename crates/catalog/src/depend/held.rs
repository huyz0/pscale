//! Locks on what an object uses and on what uses it, so that neither goes while the other is defined.

use std::collections::BTreeSet;

use pscale_sql::{SqlError, SqlState, TableDef, uses};
use pscale_store::Txn;
use pscale_txn::LockMode;

use super::{Target, user_of};
use crate::snapshot::Snapshot;
use crate::stored::{At, USES};
use crate::{Database, Error};

impl Database {
    /// What is locked for relation `id`, an index's table, and in what group.
    pub(crate) fn lock_of(&self, known: &Snapshot, id: u32) -> Option<(u32, u64)> {
        if let Some(t) = known.table_of(id) {
            return Some((t.def.id, t.group));
        }
        let own = known.sequence_by_id(id).is_some() || known.view_with(id).is_some();
        own.then_some((id, self.home()))
    }

    /// Locks the relations that `new` names and `old` does not, but for those `made` with it, so that
    /// nobody drops one before this transaction is over: who does then finds what
    /// [`note_uses`](Self::note_uses) notes. An error if one that was `seen`, in the catalog that names
    /// were looked up in, goes before it is locked (`dependencyLockAndCheckObject`); a number that no
    /// relation has is nobody's.
    pub(crate) async fn hold_used(
        &self,
        txn: &Txn,
        (old, new): (Option<&TableDef>, &TableDef),
        made: &[u32],
        seen: Option<&Snapshot>,
    ) -> Result<(), Error> {
        let of = |t: &TableDef| -> Result<BTreeSet<u32>, Error> {
            Ok(uses(t)?.into_iter().map(|u| u.of).collect())
        };
        let mut wanted = of(new)?;
        if !wanted.is_empty() {
            let known = old.map(of).transpose()?.unwrap_or_default();
            wanted.retain(|id| !known.contains(id) && !made.contains(id) && *id != new.id);
        }
        if wanted.is_empty() {
            return Ok(());
        }
        let lock = |known: &Snapshot, id| self.lock_of(known, id);
        let has = |known: &Snapshot, id: &u32| lock(known, *id).is_some();
        let mut known = Snapshot::newest(txn, self).await?;
        wanted.retain(|id| has(&known, id) || seen.is_some_and(|s| has(s, id)));
        if wanted.is_empty() {
            return Ok(());
        }
        let mut locked = BTreeSet::new();
        loop {
            let places = wanted.iter().filter_map(|id| lock(&known, *id));
            let new: Vec<_> = places.filter(|of| !locked.contains(of)).collect();
            if new.is_empty() {
                break;
            }
            for of in new {
                self.lock_table(txn, of, LockMode::Share).await?;
                locked.insert(of);
            }
            // A lock may have been waited for, and a table that was attached meanwhile be in another group.
            known = Snapshot::newest(txn, self).await?;
        }
        if !wanted.iter().all(|id| has(&known, id)) {
            let e = "referenced relation was concurrently dropped";
            return Err(SqlError::new(SqlState::UNDEFINED_OBJECT, e).into());
        }
        Ok(())
    }

    /// Locks the tables and views that name `of`, but for those `gone`, and waits for who changes them.
    pub(super) async fn lock_users(
        &self,
        txn: &Txn,
        of: &Target,
        gone: &[u32],
    ) -> Result<(), Error> {
        let mut locked = BTreeSet::new();
        loop {
            let before = locked.len();
            for row in USES
                .all(txn, self.id(), At::Latest, Some(of.id))
                .await?
                .iter()
            {
                let (user, part) = user_of(row)?;
                if of.is_needed_as(part) && !gone.contains(&user) && locked.insert(user) {
                    let group = self.group_of(txn, user).await?;
                    self.lock_whole(txn, (user, group), LockMode::Update)
                        .await?;
                }
            }
            // Those that another transaction has dropped or changed meanwhile are read again.
            if locked.len() == before {
                return Ok(());
            }
        }
    }
}
