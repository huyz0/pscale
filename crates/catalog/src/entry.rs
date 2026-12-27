//! A row's keys: its own, and one per index.
//!
//! An entry of a unique index with no null is keyed by the indexed columns alone, so two rows
//! cannot both have it; any other entry has the row's key columns after them. The value tells
//! where the row is: `TAIL` and the length of the row's key columns at the end of the entry's
//! key, or `HERE` and those columns themselves.

use pscale_exec::plan::TableRef;
use pscale_exec::types::Datum;
use pscale_exec::{ExecError, Result, SqlState};
use pscale_sql::IndexDef;

use crate::key;

/// The row's key columns end the entry's key; two bytes hold their length.
const TAIL: u8 = 0;
/// The row's key columns follow.
const HERE: u8 = pscale_txn::ROW_FOLLOWS;

/// Writes the key of `row` of `table` over `out`.
pub fn row_key(out: &mut Vec<u8>, db: u64, table: &TableRef, row: &[Datum]) -> Result<()> {
    begin(out, db, table, table.stored_under()?);
    push_all(out, &table.primary_key, row)?;
    check_length(out)
}

/// Writes the key of `row`'s entry in `index` over `out`, and its value over `value`;
/// `row_key` is the row's own. Returns whether the key may be held by one row only.
pub fn index_entry(
    out: &mut Vec<u8>,
    value: &mut Vec<u8>,
    db: u64,
    table: &TableRef,
    index: &IndexDef,
    row: &[Datum],
    row_key: &[u8],
) -> Result<bool> {
    begin(out, db, table, index.stored_under());
    push_all(out, &index.columns, row)?;
    let own = &row_key[key::PREFIX..];
    let alone = index.unique && index.columns.iter().all(|c| !row[*c].is_null());
    value.clear();
    if alone {
        value.push(HERE);
        value.extend_from_slice(own);
    } else {
        out.extend_from_slice(own);
        value.push(TAIL);
        // A key is at most 8 KiB.
        value.extend_from_slice(&(own.len() as u16).to_le_bytes());
    }
    check_length(out)?;
    Ok(alone)
}

/// The row's key columns, as an index entry has them.
#[inline]
pub(crate) fn own_columns<'a>(entry: &'a [u8], value: &'a [u8]) -> Result<&'a [u8]> {
    let own = match value {
        [HERE, own @ ..] => Some(own),
        [TAIL, a, b] => entry
            .len()
            .checked_sub(usize::from(u16::from_le_bytes([*a, *b])))
            .filter(|at| *at >= key::PREFIX)
            .and_then(|at| entry.get(at..)),
        _ => None,
    };
    own.ok_or_else(corrupt)
}

#[cold]
fn corrupt() -> ExecError {
    ExecError::new(SqlState::DataCorrupted, "corrupt index entry")
}

/// Writes the key of the row that an index entry stands for over `out`; the rows of its table are
/// stored under `heap`.
pub fn row_of_entry(out: &mut Vec<u8>, heap: u32, entry: &[u8], value: &[u8]) -> Result<()> {
    let own = own_columns(entry, value)?;
    let table = entry.get(..key::PREFIX - 4).ok_or_else(corrupt)?;
    out.clear();
    out.extend_from_slice(table);
    out.extend_from_slice(&heap.to_be_bytes());
    out.extend_from_slice(own);
    Ok(())
}

/// Table ids are 32 bits wide; the executor's reference has room for more.
fn begin(out: &mut Vec<u8>, db: u64, table: &TableRef, index: u32) {
    key::begin(out, db, table.id as u32, index);
}

fn push_all(out: &mut Vec<u8>, columns: &[usize], row: &[Datum]) -> Result<()> {
    columns.iter().try_for_each(|c| key::push(out, &row[*c]))
}

fn check_length(k: &[u8]) -> Result<()> {
    if k.len() <= key::MAX {
        return Ok(());
    }
    Err(ExecError::new(
        SqlState::ProgramLimitExceeded,
        format!(
            "index row size {} exceeds the maximum {}",
            k.len(),
            key::MAX
        ),
    ))
}
