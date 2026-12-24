//! The rows nearest to a vector, by a search index as the statement's view sees it: what is committed at its
//! snapshot, with the transaction's own writes laid over.

use std::ops::ControlFlow;
use std::pin::pin;

use pscale_exec::interrupt::Reason;
use pscale_exec::memory::Reservation;
use pscale_exec::plan::{Measure, NearRef, TableRef};
use pscale_exec::scalar::vector::Vector;
use pscale_exec::types::{Datum, TypeKind};
use pscale_exec::{ExecError, Result};
use pscale_search::IndexError;

use pscale_search::vectors::{self, Change, Near, Similarity};
use pscale_store::KeyRange;
use tokio::runtime::Handle;
use tokio::task::block_in_place;

use super::keys::Keys;
use super::{Reader, settle, store_error};
use crate::search::about::{self, Vectors};

/// The most bytes of the transaction's own rows that are laid over the index. With more, all rows are scanned.
const OWN: usize = 16 << 20;
/// How many of them at once, between two looks at whether the statement is to stop.
const PIECE: usize = 1 << 20;

/// Of the rows that the index has, one of this many is found at most: to read more by their keys costs
/// more than to scan all.
const SHARE: usize = 4;

/// The keys of the `rows` rows of `table` whose column is nearest to `query`. None if the index does not
/// serve: whatever its reason, the statement does not fail for it.
pub(super) fn nearest(
    of: &Reader,
    table: &TableRef,
    index: &NearRef,
    (query, rows): (&Datum, usize),
) -> Result<Option<Keys>> {
    let Datum::Packed(TypeKind::Vector, query) = query else {
        return Ok(None);
    };
    let (Some(keeper), None) = (&of.keeper, of.group_of(table)?) else {
        return Ok(None);
    };
    let similarity = match index.measure {
        Measure::L2 => Similarity::Euclidean,
        Measure::InnerProduct => Similarity::InnerProduct,
        Measure::Cosine => Similarity::Angle,
    };
    let Some(vectors) = Vectors::of(&table.columns, index.column, similarity) else {
        return Ok(None);
    };
    let Some(target) = vectors.target(Vector::of(query)) else {
        return Ok(None);
    };
    let range = about::rows_of(of.db, table.id as u32);
    // Before the index is asked for: it then has all that the view is to see.
    settle(&of.stop, of.txn.read_index(of.view, &range))?;
    let asked = || of.stop.interrupt.get().is_some();
    let index = block_in_place(|| {
        let open = pin!(keeper.reader(&range, index.id, &asked));
        Handle::current().block_on(of.stop.or_stopped(open))
    });
    let near = Near {
        vector: target,
        rows,
        depth: of.depth.max(2 * rows),
        share: SHARE,
    };
    let mut own = Own {
        of,
        vectors: &vectors,
        left: range,
        room: OWN,
        held: of.budget.reservation(),
        failed: None,
    };
    let found = index
        .map_err(Reason::error)?
        .and_then(|index| vectors::nearest(&index, of.view.ts().as_u64(), &near, || own.next()));
    if let Some(e) = own.failed {
        return Err(e);
    }
    if let Some(reason) = of.stop.interrupt.get() {
        return Err(reason.error());
    }
    match found {
        Ok(Some(keys)) => Keys::whole(keys.iter().map(Vec::as_slice)).map(Some),
        // To say why is for `pscale_index_status`.
        Ok(None) | Err(_) => Ok(None),
    }
}

/// The transaction's own writes to a table, on their way to a search.
struct Own<'a> {
    of: &'a Reader,
    vectors: &'a Vectors,
    /// The keys that are not looked at yet.
    left: KeyRange,
    /// How many bytes more there may be.
    room: usize,
    held: Reservation,
    /// What the statement fails with.
    failed: Option<ExecError>,
}

impl Own<'_> {
    /// Some of those left, none at the end.
    fn next(&mut self) -> std::result::Result<Vec<Change>, IndexError> {
        if self.of.stop.interrupt.get().is_some() {
            return Err(IndexError::Stopped);
        }
        let (mut piece, mut bytes, mut bad) = (Vec::new(), 0, None);
        let mut last = Vec::new();
        let read = self
            .of
            .txn
            .own_writes(self.of.view, &self.left, |key, row| {
                let size = key.len() + row.map_or(0, <[u8]>::len);
                match self.vectors.read(key, row) {
                    Ok(change) => piece.push(change),
                    Err(e) => bad = Some(IndexError::Rows(e)),
                }
                bytes += size;
                if bytes < PIECE && bad.is_none() {
                    return ControlFlow::Continue(());
                }
                last.extend_from_slice(key);
                ControlFlow::Break(())
            });
        if let Err(e) = read {
            self.failed = Some(store_error(e));
            return Err(IndexError::Stopped);
        }
        if let Some(e) = bad {
            return Err(e);
        }
        self.room = self.room.checked_sub(bytes).ok_or(IndexError::Memory)?;
        // Twice: here and in the graph over them.
        self.held.grow(2 * bytes).map_err(|_| IndexError::Memory)?;
        if last.is_empty() {
            self.left.end = Some(self.left.start.clone());
        } else {
            last.push(0);
            self.left.start = last;
        }
        Ok(piece)
    }
}
