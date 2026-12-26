//! The rows that still refer to one that is gone (`ri_restrict`).

use std::collections::HashMap;
use std::pin::pin;

use pscale_catalog::entry::row_of_entry;
use pscale_catalog::{Table, key};
use pscale_sql::foreign::ForeignKey;
use pscale_store::{At, Chunk};
use pscale_txn::LockMode;

use super::decoded;
use super::fire::Gone;
use super::keying::{Keying, Look};
use super::scan::Newest;
use super::words::not_as_seen;
use crate::error::{Failure, Result};
use crate::run::Statement;

/// About what a key takes in a table of them, but for its bytes.
const ENTRY: usize = 2 * size_of::<(Vec<u8>, usize)>();

/// Looks for rows of `child` that refer to rows of `parent` by `key`, as they are now, whatever the
/// transaction's snapshot has.
pub(super) struct Left<'a> {
    pub(super) key: &'a ForeignKey,
    pub(super) child: &'a Table,
    pub(super) parent: &'a Table,
    /// The columns of `parent` whose values are at hand.
    pub(super) of: &'a [usize],
    /// Whether a row that has the key now will do (`NO ACTION`).
    pub(super) may_return: bool,
    /// Whether the transaction has one snapshot for all its statements.
    pub(super) one_snapshot: bool,
    /// Names the statement that Postgres would have run in an error.
    pub(super) told: &'a (dyn Fn(Failure) -> Failure + Sync),
}

/// One that was found.
pub(super) struct Found {
    /// Which of those that are gone it refers to.
    pub(super) gone: usize,
    /// The row's key, and the group that it is in.
    pub(super) row: Vec<u8>,
    pub(super) group: u64,
}

impl Left<'_> {
    /// The first of `gone` that a row refers to, and one such row.
    pub(super) async fn find(&self, st: &Statement, gone: &[&Gone]) -> Result<Option<Found>> {
        if !self.child.is_divided() {
            return self.find_in(st, gone).await;
        }
        let mut first: Option<Found> = None;
        for child in st.catalog.parts(self.child) {
            let own = child.foreign.iter().find(|k| k.name == self.key.name);
            let own = Left {
                key: own.ok_or_else(super::fire::lost)?,
                child,
                ..*self
            };
            let found = own.find_in(st, gone).await?;
            let is_first = |f: &Found| first.as_ref().is_none_or(|one| f.gone < one.gone);
            if let Some(found) = found.filter(is_first) {
                first = Some(found);
            }
        }
        Ok(first)
    }

    async fn find_in(&self, st: &Statement, gone: &[&Gone]) -> Result<Option<Found>> {
        let own = Keying::own(self.key, self.parent, self.of)?;
        let there = Keying::to_parent(self.key, self.child, self.parent)?;
        let at = st.stop.unless(pin!(st.txn.at(self.child.group))).await?;
        match Keying::to_child(self.key, self.child, self.parent, self.of)? {
            Some(k) => self.by_index(st, (&at, &there), &k, (gone, &own)).await,
            None => self.by_rows(st, (&at, &there), (gone, &own)).await,
        }
    }

    async fn by_index(
        &self,
        st: &Statement,
        by: (&At<'_>, &Keying),
        keying: &Keying,
        (gone, own): (&[&Gone], &Keying),
    ) -> Result<Option<Found>> {
        let heap = self.child.rows.stored_under()?;
        let is_row = keying.is_of_rows(self.child);
        let (mut row, mut prefix, mut key) = (Vec::new(), Vec::new(), Vec::new());
        for (i, g) in gone.iter().enumerate() {
            let is_key = own.write(st, &g.old, &mut key)? == Look::Key;
            if !is_key || keying.write(st, &g.old, &mut prefix)? != Look::Key {
                continue;
            }
            let (start, end) = key::all(&prefix);
            let mut chunk = Chunk::new();
            loop {
                let (start, end) = (start.as_ref(), end.as_ref());
                let read =
                    by.0.scan_latest(start.map(|v| &**v), end.map(|v| &**v), &mut chunk);
                st.stop.unless(pin!(read)).await?;
                for n in 0..chunk.len() {
                    let (entry, value) = chunk.row(n);
                    match is_row {
                        true => row = entry.to_vec(),
                        false => row_of_entry(&mut row, heap, entry, value)?,
                    }
                    if self.refers(st, by, &row, &key).await? {
                        let group = self.child.group;
                        return Ok(Some(Found {
                            gone: i,
                            row,
                            group,
                        }));
                    }
                }
                if !chunk.more() {
                    break;
                }
            }
        }
        Ok(None)
    }

    /// Without an index one pass over the table looks for all.
    async fn by_rows(
        &self,
        st: &Statement,
        by: (&At<'_>, &Keying),
        (gone, own): (&[&Gone], &Keying),
    ) -> Result<Option<Found>> {
        let mut held = st.budget.reservation();
        let mut first: HashMap<Vec<u8>, usize> = HashMap::new();
        let mut key = Vec::new();
        for (i, g) in gone.iter().enumerate() {
            if own.write(st, &g.old, &mut key)? == Look::Key && !first.contains_key(&key) {
                held.grow(key.len() + ENTRY)?;
                first.insert(key.clone(), i);
            }
        }
        if first.is_empty() {
            return Ok(None);
        }
        let mut rows = Newest::new(st, self.child, &self.key.columns)?;
        let (mut found, mut there) = (None::<Found>, Vec::new());
        while rows.next(by.0).await? {
            for n in 0..rows.len() {
                if by.1.write(st, rows.row(n), &mut there)? != Look::Key {
                    continue;
                }
                let Some(&gone) = first.get(&there) else {
                    continue;
                };
                if found.as_ref().is_none_or(|f| gone < f.gone)
                    && self.refers(st, by, rows.key(n), &there).await?
                {
                    let row = rows.key(n).to_vec();
                    let group = self.child.group;
                    found = Some(Found { gone, row, group });
                }
            }
        }
        Ok(found)
    }

    /// Whether the row under `row` refers to the one under `own` once who may be about to change it has
    /// done so or not, and that is still gone.
    async fn refers(
        &self,
        st: &Statement,
        (at, there): (&At<'_>, &Keying),
        row: &[u8],
        own: &[u8],
    ) -> Result<bool> {
        let lock = at.lock_object(row, LockMode::KeyShare);
        st.stop.unless(pin!(lock)).await?;
        let now = at.read_latest(row, |r| r.map(<[u8]>::to_vec));
        let mut to = Vec::new();
        let still = match st.stop.unless(pin!(now)).await? {
            Some(now) => {
                let now = decoded(&self.child.rows, now)?;
                there.write(st, &now, &mut to)? == Look::Key && to == own
            }
            None => false,
        };
        if !still && self.one_snapshot {
            // It did when it was found, and somebody was changing it.
            return Err((self.told)(not_as_seen()));
        }
        if !still {
            return Ok(false);
        }
        if !self.may_return {
            return Ok(true);
        }
        let at = st.stop.unless(pin!(st.txn.at(self.parent.group))).await?;
        let again = at.read_latest(own, |r| r.is_some());
        Ok(!st.stop.unless(pin!(again)).await?)
    }
}
