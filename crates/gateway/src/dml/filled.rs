//! The rows of a table that a query fills, which nobody else sees and which has no index yet: each goes
//! from the query's columns into its place, with no value between.

use std::pin::pin;
use std::sync::Arc;

use pscale_catalog::Table;
use pscale_catalog::entry::row_key;
use pscale_exec::batch::Batch;
use pscale_exec::ops::Ready;
use pscale_exec::row::Writer;
use pscale_exec::types::Datum;
use pscale_sql::SqlError;
use pscale_store::At;
use pscale_txn::{Added, SheetWriter};

use crate::error::Result;
use crate::pace::Pace;
use crate::run::Statement;
use crate::written::Written;

/// Writes what `source` yields, whose columns are those of `table`, into it: how many rows there are.
pub(crate) async fn fill(st: &Statement, source: &Arc<Ready>, table: &Table) -> Result<u64> {
    let row_id =
        { table.row_id() }.ok_or_else(|| SqlError::internal("a table with a key to fill"))?;
    let at = st
        .stop
        .unless(pin!(st.txn.at_all(table.groups(), Vec::new)))
        .await?;
    let mut run = st.run(source, Written::new(st))?;
    run.all();
    let mut pace = Pace::new(source, &st.node);
    let (mut batch, mut writer, mut rows) =
        (Batch::empty(), Writer::default(), SheetWriter::default());
    let (mut id, mut key) = (vec![Datum::Null; table.rows.columns.len()], Vec::new());
    let (mut count, mut last) = (0, None);
    while pace.step(&mut run, &mut batch)? {
        for row in 0..batch.rows() {
            let row = batch.sel.as_ref().map_or(row, |s| s[row] as usize);
            writer.begin(batch.columns.len())?;
            let new = st.tenure.next_row_id();
            let rises = last.replace(new).is_some_and(|last| last < new);
            id[row_id] = Datum::Int8(new);
            for (i, column) in batch.columns.iter().enumerate() {
                match i == row_id {
                    true => writer.datum(i, &id[i])?,
                    false => writer.copy(i, column, row)?,
                }
            }
            row_key(&mut key, st.db, &table.rows, &id)?;
            let added = match rises {
                true => rows.push_above(&key, writer.bytes()),
                false => rows.push(&key, writer.bytes()),
            };
            if added != Added::Yes {
                write(st, &at, &mut rows).await?;
                rows.push(&key, writer.bytes());
            }
            count += 1;
        }
    }
    write(st, &at, &mut rows).await?;
    Ok(count)
}

/// Writes the rows that `rows` has, and empties it.
async fn write(st: &Statement, at: &At<'_>, rows: &mut SheetWriter) -> Result<()> {
    let Some(sheet) = rows.take().map(Arc::new) else {
        return Ok(());
    };
    let written = st
        .stop
        .unless(pin!(at.write_sheet(st.view, &sheet)))
        .await?;
    if written.is_some() {
        return Err(SqlError::internal("a row's number was given out twice").into());
    }
    Ok(())
}
