//! The reference evaluator's DML nodes: insert, update and delete over the in-memory tables,
//! with the per-row constraint checks Postgres makes.

use pscale_exec::expr::Expr;
use pscale_exec::plan::{PhysicalPlan as P, TableRef};
use pscale_exec::types::Datum;

use super::{Eval, Result, fail, same};

impl Eval<'_, '_> {
    pub(super) fn insert(
        &mut self,
        table: &TableRef,
        source: &P,
        returning: &[(Expr, String)],
    ) -> Result<Vec<Vec<Datum>>> {
        let rows = self.node(source)?;
        let mut out = Vec::new();
        for r in rows {
            self.check(table, &r, None)?;
            out.extend(self.returned(returning, &r)?);
            self.tables.entry(table.id).or_default().push(r);
        }
        Ok(out)
    }

    pub(super) fn update(
        &mut self,
        (table, joined): (&TableRef, bool),
        assignments: &[(usize, Expr)],
        source: &P,
        returning: &[(Expr, String)],
    ) -> Result<Vec<Vec<Datum>>> {
        let rows = self.node(source)?;
        let mut out = Vec::new();
        let mut taken = vec![false; self.tables.get(&table.id).map_or(0, Vec::len)];
        for r in rows {
            let mut new = r.clone();
            for (c, e) in assignments {
                new[*c] = self.eval(e, &r)?;
            }
            let width = table.columns.len();
            // A row that the join gives twice is changed once.
            let Some(at) = self.find((table, joined), &r, &mut taken)? else {
                continue;
            };
            self.check(table, &new[..width], Some(at))?;
            out.extend(self.returned(returning, &new)?);
            new.truncate(width);
            if let Some(t) = self.tables.get_mut(&table.id) {
                t[at] = new;
            }
        }
        Ok(out)
    }

    pub(super) fn delete(
        &mut self,
        (table, joined): (&TableRef, bool),
        source: &P,
        returning: &[(Expr, String)],
    ) -> Result<Vec<Vec<Datum>>> {
        let rows = self.node(source)?;
        let mut out = Vec::new();
        let mut taken = vec![false; self.tables.get(&table.id).map_or(0, Vec::len)];
        for r in &rows {
            let found = self.find((table, joined), r, &mut taken)?;
            if found.is_some() {
                out.extend(self.returned(returning, r)?);
            }
        }
        if let Some(t) = self.tables.get_mut(&table.id) {
            let mut i = 0;
            t.retain(|_| {
                i += 1;
                !taken[i - 1]
            });
        }
        Ok(out)
    }

    /// The `RETURNING` row for `row`, if the statement returns any.
    fn returned(&self, returning: &[(Expr, String)], row: &[Datum]) -> Result<Option<Vec<Datum>>> {
        if returning.is_empty() {
            return Ok(None);
        }
        Ok(Some(
            returning
                .iter()
                .map(|(e, _)| self.eval(e, row))
                .collect::<Result<_>>()?,
        ))
    }

    /// The stored row a DML source read, not yet claimed by an earlier source row; none if all like
    /// it are and rows are `joined` to others, which may give one twice.
    fn find(
        &self,
        (table, joined): (&TableRef, bool),
        row: &[Datum],
        taken: &mut [bool],
    ) -> Result<Option<usize>> {
        let rows = self.tables.get(&table.id).map_or(&[][..], Vec::as_slice);
        let row = &row[..table.columns.len()];
        let at = (0..rows.len()).find(|&i| !taken[i] && same(&rows[i], row));
        match at {
            Some(at) => taken[at] = true,
            None if joined => {}
            None => return Err(fail("XX000", "a DML source row is not in its table")),
        }
        Ok(at)
    }

    /// `NOT NULL` and the primary key's uniqueness, as Postgres checks them per row.
    fn check(&self, table: &TableRef, row: &[Datum], at: Option<usize>) -> Result<()> {
        for (c, d) in table.columns.iter().zip(row) {
            if !c.nullable && d.is_null() {
                return Err(fail(
                    "23502",
                    format!(
                        "null value in column \"{}\" of relation \"{}\" violates not-null constraint",
                        c.name, table.name
                    ),
                ));
            }
        }
        if table.primary_key.is_empty() {
            return Ok(());
        }
        let key: Vec<Datum> = table.primary_key.iter().map(|&i| row[i].clone()).collect();
        let rows = self.tables.get(&table.id).map_or(&[][..], Vec::as_slice);
        let clash = rows.iter().enumerate().any(|(i, r)| {
            Some(i) != at
                && same(
                    &table
                        .primary_key
                        .iter()
                        .map(|&i| r[i].clone())
                        .collect::<Vec<_>>(),
                    &key,
                )
        });
        if clash {
            return Err(fail(
                "23505",
                format!(
                    "duplicate key value violates unique constraint \"{}_pkey\"",
                    table.name
                ),
            ));
        }
        Ok(())
    }
}
