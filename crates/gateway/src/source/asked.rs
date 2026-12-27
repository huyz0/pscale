//! A question to a search index, as the statement's view sees it: what is committed at its snapshot, with the
//! transaction's own writes laid over.

use std::error::Error;
use std::ops::{Bound, ControlFlow};
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use pscale_catalog::key;
use pscale_exec::interrupt::Reason;
use pscale_exec::memory::{MemoryBudget, Reservation};
use pscale_exec::plan::TableRef;
use pscale_exec::types::TypeKind;
use pscale_exec::{ExecError, Result};
use pscale_search::vectors::Change;
use pscale_search::{IndexError, SearchIndex};
use pscale_store::KeyRange;
use pscale_txn::{Sought, Write};
use tokio::runtime::Handle;
use tokio::task::block_in_place;

use super::keys::Keys;
use super::{InGroup, Reader, settle, store_error};

/// The most bytes of the transaction's own rows that are laid over the index. With more, all rows are scanned.
const OWN: usize = 16 << 20;
/// How many of them at once, between two looks at whether the statement is to stop.
const PIECE: usize = 1 << 20;

/// What it costs to scan a row, but for what is looked at in it.
pub(super) const ROW: Duration = Duration::from_nanos(200);

/// What a row that is found takes besides its key, about.
const HIT: usize = 64;

/// What a row, or that there is none, is to an index.
type Read<'a> =
    dyn Fn(&[u8], Option<&[u8]>) -> std::result::Result<Change, Box<dyn Error + Send + Sync>> + 'a;

/// Which index is asked, and what about.
pub(super) struct Asked<'a> {
    /// The rows of its table.
    pub(super) range: &'a KeyRange,
    pub(super) index: u64,
    pub(super) read: &'a Read<'a>,
    /// What it costs to scan a row, at the least.
    pub(super) row: Duration,
    /// Which rows it finds, if not every one may be.
    pub(super) sought: Option<&'a Sought>,
}

/// The transaction's own writes, a piece at each call and none at the end.
pub(super) type Own<'a> = dyn FnMut() -> std::result::Result<Vec<Change>, IndexError> + 'a;

/// The memory that a search takes of a query's.
pub(super) struct Hold<'a> {
    budget: &'a MemoryBudget,
    held: Reservation,
    /// What the statement fails with.
    failed: Option<ExecError>,
}

impl<'a> Hold<'a> {
    pub(super) fn of(budget: &'a MemoryBudget) -> Hold<'a> {
        Hold {
            budget,
            held: budget.reservation(),
            failed: None,
        }
    }

    /// Takes `bytes` in all. False if that is too much for a query: the statement is the scan's, which keeps
    /// less. If it is others that use the memory this fails: it would be slow for a reason that nobody sees.
    pub(super) fn resize(&mut self, bytes: usize) -> Result<bool> {
        let more = bytes.saturating_sub(self.held.bytes());
        match self.held.resize(bytes) {
            Ok(()) => Ok(true),
            Err(_) if self.budget.is_over(more) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// [`Self::resize`] within a search, which ends if it cannot.
    pub(super) fn take(&mut self, bytes: usize) -> std::result::Result<(), IndexError> {
        match self.resize(bytes) {
            Ok(true) => Ok(()),
            Ok(false) => Err(IndexError::Memory),
            Err(e) => {
                self.failed = Some(e);
                Err(IndexError::Memory)
            }
        }
    }

    pub(super) fn bytes(&self) -> usize {
        self.held.bytes()
    }

    pub(super) fn into_inner(self) -> Reservation {
        self.held
    }
}

/// What `search` finds in the index, with the memory of `held`. None if the index does not serve: whatever its
/// reason, the statement does not fail for it, but where other queries have the memory.
pub(super) fn ask<T>(
    of: &Reader,
    asked: &Asked<'_>,
    held: &mut Hold<'_>,
    search: impl FnOnce(
        &SearchIndex,
        &mut Own<'_>,
        &mut Hold<'_>,
    ) -> std::result::Result<Option<T>, IndexError>,
) -> Result<Option<T>> {
    let Some(keeper) = &of.keeper else {
        return Ok(None);
    };
    let range = asked.range;
    // Before the index is asked for: it then has all that the view is to see.
    settle(&of.stop, of.txn.read_index(of.view, range, asked.sought))?;
    let stopped = || of.stop.interrupt.get().is_some();
    let open = |wait| {
        let open = pin!(keeper.reader(range, asked.index, (&stopped, wait)));
        let open = Handle::current().block_on(of.stop.or_stopped(open));
        open.map_err(Reason::error)
    };
    let mut own = Writes {
        of,
        read: asked.read,
        left: range.clone(),
        room: OWN,
        held: Hold::of(&of.budget),
    };
    // Both may wait for what tasks of this runtime read.
    let found = block_in_place(|| {
        let mut index = open(of.wait)?;
        if matches!(index, Err(IndexError::Busy | IndexError::Stopped)) {
            index = open(scan_time(of, range, asked.row)?.saturating_sub(of.wait))?;
        }
        Ok(index.and_then(|index| search(&index, &mut || own.next(), held)))
    })?;
    if let Some(e) = own.held.failed.or(held.failed.take()) {
        return Err(e);
    }
    if let Some(reason) = of.stop.interrupt.get() {
        return Err(reason.error());
    }
    // To say why is for `pscale_index_status`.
    Ok(found.unwrap_or(None))
}

/// `keys` for the rows to be read by, whether they are `all`, and `held` for what they take; none if that is too much.
pub(super) fn hold_keys(
    keys: Vec<Vec<u8>>,
    mut held: Hold<'_>,
    all: bool,
) -> Result<Option<(Keys, bool, Reservation)>> {
    // Twice: as they were found, and one after the other.
    let bytes: usize = keys.iter().map(Vec::len).sum();
    if !held.resize(keys.len() * HIT + 2 * bytes)? {
        return Ok(None);
    }
    let whole = Keys::whole(keys.iter().map(Vec::as_slice))?;
    held.resize(keys.len() * HIT + bytes)?;
    Ok(Some((whole, all, held.into_inner())))
}

/// How long a scan of the rows takes at the least, about, on one core and with all of them in memory, where
/// `each` takes so long. To wait as long for an index makes a statement that scans in the end take twice the
/// time.
fn scan_time(of: &Reader, rows: &KeyRange, each: Duration) -> Result<Duration> {
    let end = rows
        .end
        .as_deref()
        .map_or(Bound::Unbounded, Bound::Excluded);
    let own = InGroup {
        txn: Arc::clone(&of.txn),
        stop: Arc::clone(&of.stop),
        group: None,
    };
    let weight = own.weigh(Bound::Included(&rows.start[..]), end)?;
    let rows = weight.map_or(0, |w| w.keys + w.own);
    Ok(each.saturating_mul(u32::try_from(rows).unwrap_or(u32::MAX)))
}

/// How long a row's key in `table` may be.
pub(super) fn longest(table: &TableRef) -> usize {
    let one = |&c: &usize| match table.columns.get(c)?.ty.kind {
        TypeKind::Int2 | TypeKind::Int4 | TypeKind::Int8 => Some(9),
        TypeKind::Date | TypeKind::Timestamp | TypeKind::TimestampTz => Some(9),
        TypeKind::Uuid => Some(17),
        _ => None,
    };
    let columns: Option<usize> = table.primary_key.iter().map(one).sum();
    columns.map_or(key::MAX, |n| key::PREFIX + n)
}

/// About what `rows` rows take that are found, if none has a key longer than `key`.
pub(super) fn room(rows: usize, key: usize) -> usize {
    rows * (HIT + key)
}

/// The transaction's own writes to a table, on their way to a search.
struct Writes<'a> {
    of: &'a Reader,
    read: &'a Read<'a>,
    /// The keys that are not looked at yet.
    left: KeyRange,
    /// How many bytes more there may be.
    room: usize,
    held: Hold<'a>,
}

impl Writes<'_> {
    /// Some of those left, none at the end.
    fn next(&mut self) -> std::result::Result<Vec<Change>, IndexError> {
        if self.of.stop.interrupt.get().is_some() {
            return Err(IndexError::Stopped);
        }
        // Nobody else gets at the store until the rows are copied, so they are read after that.
        let mut rows: Vec<Write> = Vec::new();
        let (mut bytes, mut is_full, mut more) = (0, false, false);
        let (held, room) = (&mut self.held, self.room);
        let copied = self
            .of
            .txn
            .own_writes(self.of.view, &self.left, |key, row| {
                let size = key.len() + row.map_or(0, <[u8]>::len);
                bytes += size;
                // Three times: this copy, what is read of it, and the index over that.
                is_full = bytes > room || held.take(held.bytes() + 3 * size).is_err();
                if is_full {
                    return ControlFlow::Break(());
                }
                rows.push((key.into(), row.map(Into::into)));
                more = bytes >= PIECE;
                if more {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            });
        if let Err(e) = copied {
            self.held.failed = Some(store_error(e));
            return Err(IndexError::Stopped);
        }
        if is_full {
            return Err(IndexError::Memory);
        }
        self.room -= bytes;
        match rows.last() {
            Some((key, _)) if more => self.left.start = [key, &[0][..]].concat(),
            _ => self.left.end = Some(self.left.start.clone()),
        }
        let mut piece = Vec::with_capacity(rows.len());
        for (key, row) in rows {
            if self.of.stop.interrupt.get().is_some() {
                return Err(IndexError::Stopped);
            }
            piece.push((self.read)(&key, row.as_deref()).map_err(IndexError::Rows)?);
        }
        let kept = self.held.bytes() - bytes;
        self.held.take(kept)?;
        Ok(piece)
    }
}

#[cfg(test)]
mod tests {
    use pscale_exec::types::{Field, SqlType};

    use super::*;

    #[test]
    fn a_key_is_as_long_as_its_columns_may_be() {
        let table = |kinds: &[TypeKind]| TableRef {
            alias: None,
            id: 1,
            name: "t".into(),
            columns: kinds
                .iter()
                .map(|&k| Field::new("c", SqlType::of(k), false))
                .collect(),
            primary_key: (0..kinds.len()).collect(),
            short: None,
            scan: 0,
            heap: 0,
        };
        let fixed = [
            (TypeKind::Int8, 9),
            (TypeKind::TimestampTz, 9),
            (TypeKind::Uuid, 17),
        ];
        for (kind, takes) in fixed {
            assert_eq!(longest(&table(&[kind])), key::PREFIX + takes);
            assert_eq!(
                longest(&table(&[kind, TypeKind::Date])),
                key::PREFIX + takes + 9
            );
        }
        assert_eq!(longest(&table(&[TypeKind::Int4, TypeKind::Text])), key::MAX);
    }

    #[test]
    fn the_keys_that_are_found_are_paid_for() {
        assert_eq!(room(10, 16), 10 * (HIT + 16));
        let keys = || vec![vec![7; 50]; 1000];
        let hold = |limit| {
            let budget = MemoryBudget::new(limit);
            let held = hold_keys(keys(), Hold::of(&budget), true).unwrap();
            held.map(|(_, all, held)| (all, held.bytes()))
        };
        // While they are made one after the other there are two of each.
        let most = room(1000, 2 * 50);
        assert_eq!(hold(most), Some((true, room(1000, 50))));
        assert_eq!(hold(most - 1), None);
    }
}
