//! What a statement sees: the lock it takes first, its view and the catalog there.

use std::pin::pin;
use std::sync::{Arc, PoisonError};

use pscale_catalog::Snapshot;
use pscale_exec::types::Datum;
use pscale_sql::Catalog;
use pscale_sql::Division;
use pscale_sql::cache::{CacheKey, Common};
use pscale_sql::plan::Program;
use pscale_store::Txn;
use pscale_txn::{LockMode, View};

use crate::ahead::{self, Ahead};
use crate::error::Result;
use crate::foresee;
use crate::locks::Locked;
use crate::portal::Plan;
use crate::run::Text;
use crate::session::Session;
use crate::source::sizes::Sized;

/// The key of a row to read ahead, and how its statement locks it if that is known.
type Row = (Vec<u8>, Option<LockMode>);

/// A table, its group, and how it is locked.
type Lock = ((u32, u64), LockMode);

/// What a statement reads: its transaction, its view and the catalog there.
pub(crate) struct Seen {
    pub(crate) txn: Arc<Txn>,
    pub(crate) view: View,
    pub(crate) catalog: Arc<Snapshot>,
    /// The row it begins with, if that was read already.
    pub(crate) ahead: Option<Ahead>,
}

impl Session {
    /// The catalog that is `seen`, with the sizes of its tables.
    pub(crate) fn sized<'a>(&'a self, seen: &'a Seen) -> Sized<'a> {
        Sized {
            catalog: &seen.catalog,
            sizes: &self.db.sizes,
            history: &self.db.history,
            txn: &seen.txn,
            stop: &self.stop,
            db: self.db.data.id(),
            home: self.db.data.home(),
            spread: self.db.data.is_spread(),
        }
    }

    /// The plans that the database has in common with others whose schema is that of `catalog`, if it is to use them.
    /// Those of a database that is spread say where its tables are.
    pub(crate) fn common<'a>(&self, catalog: &'a Snapshot) -> Option<&'a Arc<Common>> {
        let uses = self.gucs.get().share_plans && !self.db.data.is_spread();
        catalog.plans().filter(|_| uses)
    }

    /// The same for a plan that was made under `key`: none if that is not of `catalog` but of an older one, or a newer.
    pub(crate) fn common_under<'a>(
        &self,
        key: &CacheKey,
        catalog: &'a Snapshot,
    ) -> Option<&'a Arc<Common>> {
        self.common(catalog)
            .filter(|_| key.catalog_version == Catalog::version(catalog))
    }

    /// What a statement that begins now sees.
    pub(crate) async fn see(&mut self) -> Result<Seen> {
        self.look(None, None).await
    }

    /// Locks table `lock` in its group in its mode if there is one, then starts a
    /// statement; with one snapshot for the transaction the statement comes first, as in Postgres. If
    /// the lock is on its way to another group, the row under `row` there is asked for too, and locked
    /// in its mode if it can be at once.
    async fn look(&mut self, lock: Option<Lock>, row: Option<Row>) -> Result<Seen> {
        self.keep_last()?;
        let (db, limits) = (&self.db.data, self.gucs.get().limits);
        let one = self.block.one_snapshot();
        let (apart, here) = match lock {
            Some(((_, group), _)) if one || group != db.home() => (lock, None),
            _ => (None, lock),
        };
        let here = here.map(|((id, _), mode)| (id, mode));
        let (mut sight, mut ahead) = (None, None);
        if let Some((table, lock)) = apart {
            // With a row, what the statement sees is chosen before the lock is there: that does unless
            // the lock had to be waited for or the table was defined anew, which its answer says.
            let txn = if one || row.is_some() {
                let (txn, first) = self.block.txn_with(db, limits, None)?;
                sight = match first {
                    Some(s) => Some(s),
                    None => Some(self.stop.unless(pin!(db.start(&txn, None))).await?),
                };
                txn
            } else {
                self.block.txn(db, limits)?
            };
            match (row, sight) {
                (Some((key, mode)), Some(s)) => {
                    let of = (s.view, &key[..], mode);
                    let both = Box::pin(db.lock_table_and_read(&txn, table, lock, of));
                    let read = self.stop.unless(pin!(both)).await?;
                    match read {
                        Some(row) => ahead = Some(Ahead { key, row }),
                        None => sight = None,
                    }
                }
                _ => {
                    let lock = Box::pin(db.lock_table(&txn, table, lock));
                    self.stop.unless(pin!(lock)).await?;
                }
            }
        }
        let (txn, sight) = match sight {
            Some(s) => (self.block.txn(db, limits)?, Some(s)),
            None => self.block.txn_with(db, limits, here)?,
        };
        let sight = match sight {
            Some(s) => s,
            None => self.stop.unless(pin!(db.start(&txn, here))).await?,
        };
        let catalog = match self.block.catalog.known(db, sight, one) {
            Some(c) => c,
            // Boxed, or every statement would have room for reading a catalog.
            None => {
                let read = Box::pin(self.block.catalog.at(db, &txn, sight, one));
                self.stop.unless(pin!(read)).await?
            }
        };
        if let Some(keeper) = &self.db.keeper {
            keeper.hand_over(&catalog);
        }
        self.gucs.see(&catalog);
        self.block.outdated = false;
        let view = sight.view;
        Ok(Seen {
            txn,
            view,
            catalog,
            ahead,
        })
    }

    /// Table `id` and its group or, if it is divided, the one partition that `find` says a statement comes
    /// to, as far as the catalog kept here knows.
    fn known_leaf(
        &self,
        id: u64,
        find: impl FnOnce(&Division) -> Option<[usize; 1]>,
    ) -> Option<(u64, u64)> {
        let catalog = self.db.data.cached();
        let table = u32::try_from(id).ok().and_then(|id| catalog.by_id(id));
        let Some(by) = table.and_then(|t| t.def.divided.as_deref()) else {
            return Some((id, self.db.data.known_group(id as u32)?));
        };
        let [at] = find(by)?;
        let part = catalog.by_id(by.parts[at])?;
        Some((part.def.id.into(), part.group))
    }

    /// [`see`](Self::see) for a prepared write, or a query that locks rows, with its first table locked
    /// first: what it locks is known before the catalog is read, and need not be read twice. `None` for anything else, and in a
    /// transaction that may not write: that is said first.
    pub(crate) async fn lock_and_see(&mut self, text: Text<'_>) -> Result<Option<(Seen, Locked)>> {
        let Text::Prepared(p, params) = text else {
            return Ok(None);
        };
        let bind = &self.gucs.get().bind;
        let written = |p: &Plan| match p.prepared.program() {
            Ok((program @ Program::Write(w), literals)) if p.prepared.is_planned_under(bind) => {
                // One that this transaction made may have no group known here.
                let (id, group) = match w.table.is_divided() {
                    false => (w.table.id, self.db.data.known_group(w.table.id as u32)?),
                    true => self.known_leaf(w.table.id, |by| {
                        let params: Vec<Datum> = params.iter().chain(literals).cloned().collect();
                        <[usize; 1]>::try_from(foresee::written(w, by, &params)).ok()
                    })?,
                };
                let elsewhere = group != self.db.data.home();
                let row = elsewhere.then(|| {
                    let param = |n: usize| params.iter().chain(literals).nth(n.checked_sub(1)?);
                    let param = |n| param(n).cloned();
                    let here = |id| foresee::stored(foresee::table(&self.db.data.cached(), id)?);
                    let part = |id, pins: &_| {
                        foresee::stored(foresee::part(&self.db.data.cached(), id, pins)?)
                    };
                    ahead::key_of(self.db.data.id(), ahead::root(program), param, here, part)
                });
                let row = row.flatten().filter(|(table, _)| *table == w.table.id);
                Some((
                    (id, w.table.id, group, LockMode::Share),
                    row.map(|(_, key)| (key, ahead::lock_of(w))),
                ))
            }
            Ok((Program::Read(q), literals)) if p.prepared.is_planned_under(bind) => {
                let (table, _) = q.locks().first()?;
                let (id, group) = self.known_leaf(*table, |by| {
                    let params: Vec<Datum> = params.iter().chain(literals).cloned().collect();
                    foresee::read(q, *table, by, &params).map(|at| [at])
                })?;
                Some(((id, *table, group, LockMode::KeyShare), None))
            }
            _ => None,
        };
        let written = written(&p.lock().unwrap_or_else(PoisonError::into_inner));
        let Some(((id, table, group, mode), row)) = written else {
            return Ok(None);
        };
        if self.block.modes().read_only {
            return Ok(None);
        }
        let mut locked = Locked::default();
        locked.add((id, group), mode);
        if id != table {
            // One that is divided has no lock, and is in the anchor group.
            locked.add((table, self.db.data.home()), mode);
        }
        let lock = ((id as u32, group), mode);
        Ok(Some((self.look(Some(lock), row).await?, locked)))
    }
}
