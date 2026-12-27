//! The partitions that a statement is known to come to before it runs (decision OQ-102): those that it
//! names by constants and parameters. Any other is locked when a row of it comes.

use pscale_catalog::{Snapshot, Table};
use pscale_exec::expr::Expr;
use pscale_exec::ops::Ready;
use pscale_exec::plan::{PhysicalPlan, Pin};
use pscale_exec::types::Datum;
use pscale_sql::Division;
use pscale_sql::plan::program::{Write, WriteKind};

/// Rows of an insert that are looked at, at most.
const ROWS: usize = 64;

fn param(params: &[Datum]) -> impl Fn(usize) -> Option<Datum> {
    |n| params.get(n.checked_sub(1)?).cloned()
}

/// The place of the partition that has the rows with the values of `pins`.
fn place(by: &Division, pins: &[Pin]) -> Option<usize> {
    let value = |c: &usize| pins.iter().find(|(p, _)| p == c).map(|(_, v)| v);
    let values: Vec<&Datum> = by.columns.iter().map(value).collect::<Option<_>>()?;
    by.shares.find(pscale_exec::divide::hash(values).ok()?)
}

/// The partition of table `id` that has the rows with the values of `pins`.
pub(crate) fn part<'c>(catalog: &'c Snapshot, id: u64, pins: &[Pin]) -> Option<&'c Table> {
    let by = table(catalog, id)?.def.divided.as_deref()?;
    let part = catalog.by_id(by.parts[place(by, pins)?])?;
    Some(part)
}

/// Table `id`.
pub(crate) fn table(catalog: &Snapshot, id: u64) -> Option<&Table> {
    let id = u32::try_from(id).ok()?;
    catalog.by_id(id).map(|t| &**t)
}

/// The id of a table, and the number that its rows are stored under.
pub(crate) fn stored(table: &Table) -> Option<(u32, u32)> {
    Some((table.def.id, table.rows.stored_under().ok()?))
}

/// The place in `by` of the only partition whose rows `q` reads of table `id`.
pub(crate) fn read(q: &Ready, id: u64, by: &Division, params: &[Datum]) -> Option<usize> {
    place(by, &q.pins(id, param(params))?)
}

/// The places in `by` of partitions that `w` writes.
pub(crate) fn written(w: &Write, by: &Division, params: &[Datum]) -> Vec<usize> {
    let mut all = match w.kind {
        WriteKind::Insert => inserted(&w.source.root, by, params),
        _ => Vec::from_iter(read(&w.source, w.table.id, by, params)),
    };
    all.sort_unstable();
    all.dedup();
    all
}

/// The one that a row of constants and parameters goes to, whose columns `row` gives.
fn of_row<'e>(
    row: impl Fn(usize) -> Option<&'e Expr>,
    by: &Division,
    params: &[Datum],
) -> Option<usize> {
    let value = |c: &usize| match row(*c)? {
        Expr::Literal { value, .. } => Some((*c, value.clone())),
        Expr::Param { index, .. } => Some((*c, param(params)(*index as usize)?)),
        _ => None,
    };
    let pins: Option<Vec<Pin>> = by.columns.iter().map(value).collect();
    place(by, &pins?)
}

/// Those that the rows of `source` go to, as far as they are such.
fn inserted(source: &PhysicalPlan, by: &Division, params: &[Datum]) -> Vec<usize> {
    match source {
        PhysicalPlan::Values { rows, .. } => {
            let rows = rows.iter().take(ROWS);
            rows.filter_map(|r| of_row(|c| r.get(c), by, params))
                .collect()
        }
        PhysicalPlan::Project { exprs, .. } => {
            Vec::from_iter(of_row(|c| Some(&exprs.get(c)?.0), by, params))
        }
        _ => Vec::new(),
    }
}
