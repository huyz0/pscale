//! The rows nearest to a vector, by a search index as the statement's view sees it: what is committed at its
//! snapshot, with the transaction's own writes laid over.

use std::ops::{Bound, ControlFlow};
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use pscale_catalog::key;
use pscale_exec::interrupt::Reason;
use pscale_exec::memory::Reservation;
use pscale_exec::plan::{Measure, NearRef, TableRef};
use pscale_exec::scalar::vector::Vector;
use pscale_exec::types::{Datum, TypeKind};
use pscale_exec::{ExecError, Result};
use pscale_search::vectors::{self, Change, Near, Similarity};
use pscale_search::{IndexError, SearchIndex};
use pscale_store::KeyRange;
use tokio::runtime::Handle;
use tokio::task::block_in_place;

use super::keys::Keys;
use super::{InGroup, Reader, settle, store_error};
use crate::guc::Look;
use crate::search::about::{self, Vectors};

/// The most bytes of the transaction's own rows that are laid over the index. With more, all rows are scanned.
const OWN: usize = 16 << 20;
/// How many of them at once, between two looks at whether the statement is to stop.
const PIECE: usize = 1 << 20;

/// What it costs to scan a row, and how much of its vector goes through a core in a nanosecond.
const ROW: Duration = Duration::from_nanos(200);
const BYTES_PER_NANO: u64 = 8;

/// Of the rows that the index has, one of this many is found at most. To find a row and read it by its key
/// takes as long as to scan about so many (3 and 0.1 us with 128 dimensions, 10 and 0.35 us with 960).
const SHARE: usize = 32;

/// The most rows that one search finds, as many as pgvector goes through by itself (`hnsw.max_scan_tuples`);
/// how many vectors a segment reads for each to choose them; and the most bytes of these. Nothing ends a
/// search under way, so it is to be short.
const MOST: usize = 20_000;
const CHOICE: usize = 8;
const MOST_BYTES: usize = 64 << 20;

/// What a row that is found takes besides its key, about; and what each segment takes for each that it is to
/// look at closely: 16 bytes for a candidate, of which it keeps itself and [`CHOICE`] more, with as much room again.
const HIT: usize = 64;
const CANDIDATES: usize = 2 * (1 + CHOICE) * 16;

/// The keys of the `rows` rows of `table` whose column is nearest to `query`, and the memory they take. None if the index does not
/// serve: whatever its reason, the statement does not fail for it, but where other queries have the memory.
pub(super) fn nearest(
    of: &Reader,
    table: &TableRef,
    index: &NearRef,
    (query, rows): (&Datum, usize),
) -> Result<Option<(Keys, Reservation)>> {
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
    let Some(depth) = depth(rows, of.look, usize::from(vectors.dims)) else {
        return Ok(None);
    };
    // Before the search nobody knows how long the keys are, only how long they may be.
    let mut held = of.budget.reservation();
    let key = longest(table);
    // Too many rows for a query are the scan's, which keeps only the nearest. If it is others that use the
    // memory the query fails: it would be slow for a reason that nobody sees.
    let fits = |r: pscale_exec::error::Result<()>, more: usize| match r {
        Ok(()) => Ok(true),
        Err(_) if of.budget.is_over(more) => Ok(false),
        Err(e) => Err(e),
    };
    let most = rows * (HIT + key);
    if !fits(held.grow(most), most)? {
        return Ok(None);
    }
    let range = about::rows_of(of.db, table.id as u32);
    // Before the index is asked for: it then has all that the view is to see.
    settle(&of.stop, of.txn.read_index(of.view, &range))?;
    let asked = || of.stop.interrupt.get().is_some();
    let open = |wait| {
        let open = pin!(keeper.reader(&range, index.id, (&asked, wait)));
        let open = Handle::current().block_on(of.stop.or_stopped(open));
        open.map_err(Reason::error)
    };
    let near = Near {
        vector: target,
        rows,
        depth,
        share: SHARE,
    };
    let mut own = Own {
        of,
        vectors: &vectors,
        left: range.clone(),
        room: OWN,
        held: of.budget.reservation(),
        failed: None,
    };
    let mut short = None;
    // Both may wait for what tasks of this runtime read.
    let found = block_in_place(|| {
        let mut index = open(of.wait)?;
        if matches!(index, Err(IndexError::Busy | IndexError::Stopped)) {
            index = open(scan_time(of, &range, &vectors)?.saturating_sub(of.wait))?;
        }
        let search = |index: Arc<SearchIndex>| {
            let candidates = index.count_segments()? * depth * CANDIDATES;
            match fits(held.grow(candidates), candidates) {
                Ok(true) => {}
                Ok(false) => return Err(IndexError::Memory),
                Err(e) => {
                    short = Some(e);
                    return Err(IndexError::Memory);
                }
            }
            vectors::nearest(&index, of.view.ts().as_u64(), &near, || own.next())
        };
        Ok(index.and_then(search))
    })?;
    if let Some(e) = own.failed {
        return Err(e);
    }
    if let Some(e) = short {
        return Err(e);
    }
    if let Some(reason) = of.stop.interrupt.get() {
        return Err(reason.error());
    }
    match found {
        Ok(Some(keys)) => {
            // Twice: as they were found, and one after the other.
            let bytes: usize = keys.iter().map(Vec::len).sum();
            let both = rows * HIT + 2 * bytes;
            let more = both.saturating_sub(held.bytes());
            if !fits(held.resize(both), more)? {
                return Ok(None);
            }
            let keys = Keys::whole(keys.iter().map(Vec::as_slice))?;
            held.resize(rows * HIT + bytes)?;
            Ok(Some((keys, held)))
        }
        // To say why is for `pscale_index_status`.
        Ok(None) | Err(_) => Ok(None),
    }
}

/// How many vectors of `dims` dimensions a search for `rows` rows is to look at closely, of each segment,
/// if a session asks for `look`; none if that takes too long.
fn depth(rows: usize, look: Look, dims: usize) -> Option<usize> {
    let most = MOST.min(MOST_BYTES / (4 * dims * CHOICE));
    let clusters = look.clusters.saturating_mul(vectors::CLOSELY).min(most);
    let least = look.depth.max(clusters);
    (rows <= most.max(least)).then_some(least.max(rows))
}

/// How long a scan of the rows takes at the least, about, on one core and with all of them in memory. To wait
/// as long for an index makes a statement that scans in the end take twice the time.
fn scan_time(of: &Reader, rows: &KeyRange, vectors: &Vectors) -> Result<Duration> {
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
    let each = ROW + Duration::from_nanos(4 * u64::from(vectors.dims) / BYTES_PER_NANO);
    Ok(each.saturating_mul(u32::try_from(rows).unwrap_or(u32::MAX)))
}

/// How long a row's key in `table` may be.
fn longest(table: &TableRef) -> usize {
    let one = |&c: &usize| match table.columns.get(c)?.ty.kind {
        TypeKind::Int2 | TypeKind::Int4 | TypeKind::Int8 => Some(9),
        TypeKind::Date | TypeKind::Timestamp | TypeKind::TimestampTz => Some(9),
        TypeKind::Uuid => Some(17),
        _ => None,
    };
    let columns: Option<usize> = table.primary_key.iter().map(one).sum();
    columns.map_or(key::MAX, |n| key::PREFIX + n)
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
        if let Err(e) = self.held.grow(2 * bytes) {
            if self.of.budget.is_over(2 * bytes) {
                return Err(IndexError::Memory);
            }
            self.failed = Some(e);
            return Err(IndexError::Stopped);
        }
        if last.is_empty() {
            self.left.end = Some(self.left.start.clone());
        } else {
            last.push(0);
            self.left.start = last;
        }
        Ok(piece)
    }
}

#[cfg(test)]
mod tests {
    use pscale_exec::types::{Field, SqlType};

    use super::*;

    #[test]
    fn a_search_is_short() {
        let look = |depth, clusters| Look { depth, clusters };
        let usual = look(40, 1);
        assert_eq!(depth(10, usual, 2), Some(40));
        assert_eq!(depth(100, usual, 2), Some(100));
        assert_eq!(depth(20_000, usual, 2), Some(20_000));
        assert_eq!(depth(20_001, usual, 2), None);
        // 64 MiB are 32,768 vectors of 2 KiB.
        assert_eq!(depth(4096, usual, 512), Some(4096));
        assert_eq!(depth(4097, usual, 512), None);
        // What a session asks for it gets,
        assert_eq!(depth(10, look(1000, 1), 2000), Some(1000));
        assert_eq!(depth(10, look(40, 10), 512), Some(320));
        assert_eq!(depth(400, look(40, 10), 512), Some(400));
        // but not all that one can ask for.
        assert_eq!(depth(10, look(40, 32_768), 512), Some(4096));
    }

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
}
