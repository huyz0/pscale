//! A chunk filled from memory alone.

use std::ops::{Bound, ControlFlow};

use pscale_sst::block::Key;
use pscale_txn::{Memory, Step};

use super::Chunk;

/// What a scan calls per row.
type Visit<'a> = &'a mut dyn FnMut(&[u8], &[u8]) -> ControlFlow<()>;

/// Rows between two looks at whether others wait: some microseconds.
const LOOK_ROWS: usize = 32;

/// Fills `chunk` from `scan`, which starts at the bound it is given; a few rows are enough once
/// others are `waiting`.
pub(crate) fn fill<E>(
    chunk: &mut Chunk,
    start: Bound<&[u8]>,
    waiting: impl Fn() -> bool,
    scan: impl FnOnce(Bound<&[u8]>, Visit<'_>) -> Result<Step<Memory<()>>, E>,
) -> Result<Step<Memory<()>>, E> {
    chunk.clear();
    if chunk.is_done() {
        return Ok(Step::Done(Memory::Has(())));
    }
    // The key to go on after is read while rows are pushed.
    let after = chunk.after().map(<[u8]>::to_vec);
    let from = after.as_deref().map_or(start, Bound::Excluded);
    let mut full = false;
    let step = scan(from, &mut |k, v| {
        let more = chunk.push(k, v);
        if more && !(chunk.len().is_multiple_of(LOOK_ROWS) && waiting()) {
            ControlFlow::Continue(())
        } else {
            if more {
                chunk.end_at(Key::whole(k));
            }
            full = true;
            ControlFlow::Break(())
        }
    })?;
    if step == Step::Done(Memory::Has(())) {
        chunk.finish(full);
    }
    Ok(step)
}
