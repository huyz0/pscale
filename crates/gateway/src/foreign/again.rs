//! Rows whose references were not there when they were written, looked at again as they are now.

use std::pin::pin;

use pscale_catalog::Table;
use pscale_exec::types::Datum;
use pscale_store::{Chunk, LOOKUPS};
use pscale_txn::{RowOp, RowOps};

use super::decoded;
use super::refer::{Refers, Sought};
use crate::error::{Failure, Result};
use crate::run::Statement;

/// How many rows are worth gathering for one call.
pub(super) const TOGETHER: usize = LOOKUPS;

/// Looks at rows, each named by its key and with the place among `refers` of the foreign key that it is
/// about, whose table is in the same place of `tables`: in one message for all of a table where they lie,
/// and in one for each foreign key where those that they refer to do. Tells of the first that breaks one.
pub(super) async fn look_again(
    st: &Statement,
    tables: &[&Table],
    refers: &[Refers<'_>],
    asked: &[(usize, &[u8])],
) -> Result<()> {
    let mut first: Option<(usize, Failure)> = None;
    for (n, child) in tables.iter().enumerate() {
        let id = child.def.id;
        if tables[..n].iter().any(|t| t.def.id == id) {
            continue;
        }
        let own = asked.iter().enumerate();
        let own = own.filter(|(_, (by, _))| tables[*by].def.id == id);
        let (places, own): (Vec<usize>, Vec<(usize, &[u8])>) = own.map(|(i, a)| (i, *a)).unzip();
        if let Some((at, e)) = look_in(st, child, refers, &own).await?
            && first.as_ref().is_none_or(|(i, _)| places[at] < *i)
        {
            first = Some((places[at], e));
        }
    }
    first.map_or(Ok(()), |(_, e)| Err(e))
}

/// The first of the rows `asked` for, all of `child`, that breaks a foreign key, and how.
async fn look_in(
    st: &Statement,
    child: &Table,
    refers: &[Refers<'_>],
    mut asked: &[(usize, &[u8])],
) -> Result<Option<(usize, Failure)>> {
    let all = asked.len();
    let at = st.stop.unless(pin!(st.txn.at(child.group))).await?;
    let mut chunk = Chunk::new();
    while !asked.is_empty() {
        let keys = asked.iter().take(LOOKUPS).map(|(_, key)| *key);
        let keys: Vec<&[u8]> = keys.collect();
        let read = at.read_many(st.view, &keys, &mut chunk);
        let (now, rest) = asked.split_at(st.stop.unless(pin!(read)).await?);
        // The transaction wrote them, so its view has them as they are; some it deleted since.
        let mut rows = Vec::with_capacity(now.len());
        let mut next = 0;
        for (_, key) in now {
            let is = next < chunk.len() && chunk.row(next).0 == *key;
            rows.push(match is {
                true => Some(decoded(&child.rows, chunk.row(next).1.to_vec())?),
                false => None,
            });
            next += usize::from(is);
        }
        let mut broken = now.len();
        for (by, r) in refers.iter().enumerate() {
            let own = now.iter().zip(&rows).enumerate();
            let own = own.filter_map(|(i, ((of, _), row))| Some((i, row.as_ref()?, *of == by)));
            let own = own.filter(|(.., is)| *is).map(|(i, row, _)| (i, row));
            broken = first_broken(st, r, own, broken).await?;
        }
        if let (Some((by, _)), Some(Some(row))) = (now.get(broken), rows.get(broken)) {
            let at = all - asked.len() + broken;
            return Ok(Some((at, refers[*by].broken(st, row))));
        }
        asked = rest;
    }
    Ok(None)
}

/// The first of `rows` that breaks `r`, if it is before the one at `end`; else that.
async fn first_broken(
    st: &Statement,
    r: &Refers<'_>,
    rows: impl Iterator<Item = (usize, &Vec<Datum>)>,
    mut end: usize,
) -> Result<usize> {
    let (mut ops, mut of, mut key) = (RowOps::default(), Vec::new(), Vec::new());
    for (i, row) in rows {
        if i >= end {
            break;
        }
        match r.sought(st, row, &mut key)? {
            Sought::Free => {}
            Sought::Mixed | Sought::Nothing => end = i,
            Sought::Row => {
                ops.push(RowOp::Refer(&key, r.heap));
                of.push(i);
            }
        }
    }
    let mut from = 0;
    while from < ops.len() {
        let ran = r.at.run_rows(st.view, &ops, from);
        let ran = async { Ok::<_, Failure>(ran.await) };
        let (done, ran) = st.stop.unless(pin!(ran)).await?;
        ran?;
        let op = (done < ops.len()).then(|| ops.get(done));
        if let Some(op) = op
            && !r.is_there(st, op.key()).await?
        {
            return Ok(of[done]);
        }
        from = done + 1;
    }
    Ok(end)
}
