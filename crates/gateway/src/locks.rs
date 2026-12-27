//! The tables that a statement locks before it runs: those it writes, and those whose rows it locks.

use std::pin::pin;
use std::sync::Arc;

use pscale_catalog::Snapshot;
use pscale_exec::ops::Ready;
use pscale_exec::plan::Strength;
use pscale_exec::types::Datum;
use pscale_sql::Division;
use pscale_sql::plan::Program;
use pscale_sql::plan::program::Write;
use pscale_txn::LockMode;

use crate::error::Result;
use crate::foresee;
use crate::see::Seen;
use crate::session::Session;
use crate::with::table_of;
use crate::written::names;

/// The tables locked so far, by id, each with the group that its lock was taken in: a table may go to another
/// while its lock is waited for ([`Snapshot`] of after that tells), and then has none there.
#[derive(Default)]
pub(crate) struct Locked {
    /// Those that are written.
    written: Vec<(u64, u64)>,
    /// Those with rows to lock.
    rows: Vec<(u64, u64)>,
}

impl Locked {
    /// Whether rows of table `id` may be written.
    pub(crate) fn writes(&self, id: u64) -> bool {
        self.written.iter().any(|(has, _)| *has == id)
    }

    pub(crate) fn add(&mut self, table: (u64, u64), mode: LockMode) {
        match mode {
            LockMode::KeyShare => self.rows.push(table),
            _ => self.written.push(table),
        }
    }

    /// What `program` with `params` is to lock next, how, and the command as a read-only transaction
    /// refuses it: a table or, of one that is divided, that itself, which has no lock, and those of its
    /// partitions that it is known to come to.
    pub(crate) fn next(
        &self,
        program: &Program,
        params: &[Datum],
        catalog: &Snapshot,
    ) -> Option<(Vec<u64>, LockMode, &'static str)> {
        let main = match program {
            Program::With(w) => &w.main,
            main => main,
        };
        let what = match main {
            Program::Write(w) => names(&w.kind).0,
            Program::Read(q) => reading(q),
            Program::With(_) => unreachable!("a statement has one WITH"),
        };
        let one = |w: &Arc<Write>| {
            // Most often it has been, and is not divided.
            if self.written.contains(&at(catalog, w.table.id)) && !w.table.is_divided() {
                return self.new_of(&w.source, params, catalog);
            }
            let own = tables(catalog, w.table.id, |by| foresee::written(w, by, params));
            let own = lacks(own, |id| self.written.contains(&at(catalog, *id)));
            { own.map(|ids| (ids, LockMode::Share)) }
                .or_else(|| self.new_of(&w.source, params, catalog))
        };
        let next = match program {
            Program::Read(_) => None,
            Program::Write(w) => one(w),
            Program::With(w) => w.writes().find_map(one),
        };
        let next = next.or_else(|| match main {
            Program::Read(q) => self.new_of(q, params, catalog),
            _ => None,
        });
        next.map(|(ids, mode)| (ids, mode, what))
    }

    /// The first table with rows that `q` locks and that is not locked yet.
    fn new_of(
        &self,
        q: &Ready,
        params: &[Datum],
        catalog: &Snapshot,
    ) -> Option<(Vec<u64>, LockMode)> {
        let has = |id: &u64| {
            let table = at(catalog, *id);
            self.written.contains(&table) || self.rows.contains(&table)
        };
        q.locks().iter().find_map(|(id, _)| {
            let all = |by: &Division| (0..by.parts.len()).collect();
            let own = tables(catalog, *id, |by| {
                foresee::read(q, *id, by, params).map_or_else(|| all(by), |at| vec![at])
            });
            Some((lacks(own, has)?, LockMode::KeyShare))
        })
    }
}

/// Table `id` with the group that it is in.
pub(crate) fn at(catalog: &Snapshot, id: u64) -> (u64, u64) {
    let table = u32::try_from(id).ok().and_then(|id| catalog.by_id(id));
    (id, table.map_or(0, |t| t.group))
}

/// Table `id` and, if it is divided, its partitions at the places that `some` gives.
fn tables(catalog: &Snapshot, id: u64, some: impl FnOnce(&Division) -> Vec<usize>) -> Vec<u64> {
    let table = u32::try_from(id).ok().and_then(|id| catalog.by_id(id));
    let mut all = Vec::with_capacity(1);
    all.push(id);
    if let Some(by) = table.and_then(|t| t.def.divided.as_deref()) {
        all.extend(some(by).iter().map(|at| u64::from(by.parts[*at])));
    }
    all
}

/// Table `id` and every partition of it, each with the group that it is in.
pub(crate) fn whole(catalog: &Snapshot, id: u64) -> Vec<(u64, u64)> {
    let all = tables(catalog, id, |by| (0..by.parts.len()).collect());
    all.iter().map(|id| at(catalog, *id)).collect()
}

/// Those of `ids` that are not among what `has` tells of, if any are.
fn lacks(mut ids: Vec<u64>, has: impl Fn(&u64) -> bool) -> Option<Vec<u64>> {
    ids.retain(|id| !has(id));
    (!ids.is_empty()).then_some(ids)
}

impl Session {
    /// Locks the tables `ids` for a statement that writes or locks rows of them. One that is divided has no
    /// lock of its own for those: whether there was any to take.
    pub(crate) async fn lock_tables(
        &self,
        seen: &Seen,
        ids: &[u64],
        mode: LockMode,
    ) -> Result<bool> {
        let mut any = false;
        for id in ids {
            let t = table_of(&seen.catalog, *id)?;
            if !t.is_divided() {
                let lock = self
                    .db
                    .data
                    .lock_table(&seen.txn, (t.def.id, t.group), mode);
                self.stop.unless(pin!(lock)).await?;
                any = true;
            }
        }
        Ok(any)
    }

    /// The same for table `id` and every partition of it; returns which, with their groups.
    pub(crate) async fn lock_whole(
        &self,
        seen: &Seen,
        id: u64,
        mode: LockMode,
    ) -> Result<Vec<(u64, u64)>> {
        let all = tables(&seen.catalog, id, |by| (0..by.parts.len()).collect());
        self.lock_tables(seen, &all, mode).await?;
        Ok(whole(&seen.catalog, id))
    }
}

/// `CreateCommandName` of the query `q`: it goes by the first rows that are locked.
fn reading(q: &Ready) -> &'static str {
    match q.locks().first() {
        None => "SELECT",
        Some((_, Strength::KeyShare)) => "SELECT FOR KEY SHARE",
        Some((_, Strength::Share)) => "SELECT FOR SHARE",
        Some((_, Strength::NoKeyUpdate)) => "SELECT FOR NO KEY UPDATE",
        Some((_, Strength::Update)) => "SELECT FOR UPDATE",
    }
}
