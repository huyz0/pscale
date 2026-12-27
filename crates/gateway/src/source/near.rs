//! The rows nearest to a value, by a search index as the statement's view sees it: here to a vector.

use std::time::Duration;

use pscale_exec::Result;
use pscale_exec::memory::Reservation;
use pscale_exec::plan::{Beside, Measure, NearRef, TableRef};
use pscale_exec::scalar::vector::Vector;
use pscale_exec::types::{Datum, TypeKind};
use pscale_search::vectors::{self, Near, Nearest, Similarity};

use super::Reader;
use super::asked::{Asked, Hold, ROW, ask, hold_keys, longest, room};
use super::keys::Keys;
use super::ranked;
use crate::guc::Look;
use crate::search::about::{self, Included, Vectors};

/// How much of a vector goes through a core in a nanosecond.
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

/// What each segment takes for each row that it is to look at closely: 16 bytes for a candidate, of which it keeps
/// itself and [`CHOICE`] more, with as much room again.
const CANDIDATES: usize = 2 * (1 + CHOICE) * 16;

/// The keys of the `rows` rows of `table` whose column is nearest to `query`, of those that meet `beside` as far as the
/// index can tell; whether it has no others, and the memory the keys take. None if the index does not
/// serve: whatever its reason, the statement does not fail for it, but where other queries have the memory.
pub(super) fn nearest(
    of: &Reader,
    (table, index): (&TableRef, &NearRef),
    (query, beside, rows): (&Datum, &[Beside<Vec<Datum>>], usize),
) -> Result<Option<(Keys, bool, Reservation)>> {
    let similarity = match index.measure {
        Measure::L2 => Similarity::Euclidean,
        Measure::InnerProduct => Similarity::InnerProduct,
        Measure::Cosine => Similarity::Angle,
        Measure::Bm25 => return ranked::best(of, (table, index), (query, beside, rows)),
    };
    let Datum::Packed(TypeKind::Vector, query) = query else {
        return Ok(None);
    };
    if of.group_of(table)?.is_some() {
        return Ok(None);
    }
    let vectors = Vectors::of(table, index.column, similarity);
    let (Some(vectors), Some(included)) = (vectors, Included::of(table, &index.included)) else {
        return Ok(None);
    };
    let Some(target) = vectors.target(Vector::of(query)) else {
        return Ok(None);
    };
    let Some(depth) = depth(rows, of.look, usize::from(vectors.dims)) else {
        return Ok(None);
    };
    // Before the search nobody knows how long the keys are, only how long they may be.
    let mut held = Hold::of(&of.budget);
    let key = longest(table);
    if !held.resize(room(rows, key) + about::weight(beside))? {
        return Ok(None);
    }
    let near = Near {
        vector: target,
        rows,
        depth,
        share: SHARE,
        beside: included.conditions(&index.included, beside).0,
    };
    let range = about::rows_of(of.db, (table.id as u32, table.stored_under()?));
    let bytes = 4 * u64::from(vectors.dims);
    let asked = Asked {
        range: &range,
        index: of.search_of(table, index.id)?,
        read: &|key, row| vectors.read(key, row, &included),
        row: ROW + Duration::from_nanos(bytes / BYTES_PER_NANO),
        sought: None,
    };
    let found = ask(of, &asked, &mut held, |index, own, held| {
        let candidates = index.count_segments()? * depth * CANDIDATES;
        held.take(held.bytes() + candidates)?;
        // If few rows meet the conditions, it finds them all.
        let few = |rows| held.take(held.bytes() + room(rows, key));
        vectors::nearest(index, of.view.ts().as_u64(), &near, own, few)
    })?;
    match found {
        Some(Nearest::First(keys)) => hold_keys(keys, held, false),
        Some(Nearest::All(keys)) => hold_keys(keys, held, true),
        None => Ok(None),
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

#[cfg(test)]
mod tests {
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
}
