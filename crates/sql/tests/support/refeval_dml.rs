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
        table: &TableRef,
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
            let at = self.find(table.id, &r, &mut taken)?;
            self.check(table, &new, Some(at))?;
            out.extend(self.returned(returning, &new)?);
            if let Some(t) = self.tables.get_mut(&table.id) {
                t[at] = new;
            }
        }
        Ok(out)
    }

    pub(super) fn delete(
        &mut self,
        table: &TableRef,
        source: &P,
        returning: &[(Expr, String)],
    ) -> Result<Vec<Vec<Datum>>> {
        let rows = self.node(source)?;
        let mut out = Vec::new();
        let mut taken = vec![false; self.tables.get(&table.id).map_or(0, Vec::len)];
        for r in &rows {
            self.find(table.id, r, &mut taken)?;
            out.extend(self.returned(returning, r)?);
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

    /// The stored row a DML source read, not yet claimed by an earlier source row.
    fn find(&self, table: u64, row: &[Datum], taken: &mut [bool]) -> Result<usize> {
        let rows = self.tables.get(&table).map_or(&[][..], Vec::as_slice);
        let at = (0..rows.len())
            .find(|&i| !taken[i] && same(&rows[i], row))
            .ok_or_else(|| fail("XX000", "a DML source row is not in its table"))?;
        taken[at] = true;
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
