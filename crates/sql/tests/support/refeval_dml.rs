//! The reference evaluator's DML nodes: insert, update and delete over the in-memory tables,
//! with the per-row constraint checks Postgres makes.

use pscale_exec::expr::Expr;
use pscale_exec::plan::{Action, OnConflict, PhysicalPlan as P, TableRef};
use pscale_exec::types::Datum;

use pscale_sql::plan::program::MET_ROWS;

use super::{Eval, Result, fail, same};

impl Eval<'_, '_> {
    pub(super) fn insert(
        &mut self,
        table: &TableRef,
        source: &P,
        returning: &[(Expr, String)],
        conflict: Option<&OnConflict>,
    ) -> Result<Vec<Vec<Datum>>> {
        let rows = self.node(source)?;
        let mut out = Vec::new();
        // The rows inserted or changed by this statement.
        let mut own: Vec<Vec<Datum>> = Vec::new();
        for r in rows {
            if let Some(c) = conflict {
                self.check_nulls(table, &r)?;
                if let Some(at) = self.clash(table, &r, None) {
                    let new = match &c.update {
                        Some(p) => self.do_update(p, table, at, &r, &own)?,
                        None => None,
                    };
                    if let Some(new) = new {
                        out.extend(self.returned(returning, &new)?);
                        own.push(new);
                    }
                    continue;
                }
                own.push(r.clone());
            }
            self.check(table, &r, None)?;
            out.extend(self.returned(returning, &r)?);
            self.tables.entry(table.id).or_default().push(r);
        }
        Ok(out)
    }

    /// Updates the row at `at`, which is in the way of `row`, as `update` says; the row after it, if
    /// it does.
    fn do_update(
        &mut self,
        update: &P,
        table: &TableRef,
        at: usize,
        row: &[Datum],
        own: &[Vec<Datum>],
    ) -> Result<Option<Vec<Datum>>> {
        let P::Update {
            assignments,
            source,
            ..
        } = update
        else {
            panic!("no update: {update:?}");
        };
        let old = self.tables[&table.id][at].clone();
        if own.iter().any(|r| same(r, &old)) {
            let e = "ON CONFLICT DO UPDATE command cannot affect row a second time";
            return Err(fail("21000", e));
        }
        let met = [&old[..], &[Datum::Int4(0)], row].concat();
        self.tables.insert(u64::from(MET_ROWS), vec![met]);
        let Some(source) = self.node(source)?.pop() else {
            return Ok(None);
        };
        let mut new = old;
        for (c, e) in assignments {
            new[*c] = self.eval(e, &source)?;
        }
        self.check(table, &new, Some(at))?;
        if let Some(t) = self.tables.get_mut(&table.id) {
            t[at].clone_from(&new);
        }
        Ok(Some(new))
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

    /// `MERGE`, each of whose rows says at `said` which of `actions` is done with it.
    pub(super) fn merge(
        &mut self,
        table: &TableRef,
        (actions, said): (&[Action], usize),
        assignments: &[(usize, Expr)],
        source: &P,
        returning: &[(Expr, String)],
    ) -> Result<Vec<Vec<Datum>>> {
        let rows = self.node(source)?;
        let (mut out, mut own) = (Vec::new(), Vec::<Vec<Datum>>::new());
        let mut before = self.tables.get(&table.id).cloned().unwrap_or_default();
        let width = table.columns.len();
        for r in rows {
            let Datum::Int4(action) = r[said] else {
                continue;
            };
            let action = actions[action as usize];
            let mut new = r.clone();
            if action != Action::Delete {
                for (c, e) in assignments {
                    new[*c] = self.eval(e, &r)?;
                }
            }
            let mut at = None;
            if action != Action::Insert {
                // One of those there were at first, and only once.
                let Some(first) = before.iter().position(|b| same(b, &r[..width])) else {
                    let e = "MERGE command cannot affect row a second time";
                    return Err(fail("21000", e));
                };
                let old = before.remove(first);
                let now = &self.tables[&table.id];
                let is_own = |row: &Vec<Datum>| own.iter().any(|o| same(o, row));
                let found = now.iter().position(|b| same(b, &old) && !is_own(b));
                at = found.or_else(|| now.iter().position(|b| same(b, &old)));
            }
            if action != Action::Delete {
                self.check(table, &new[..width], at)?;
                own.push(new[..width].to_vec());
            }
            out.extend(self.returned(returning, &new)?);
            let rows = self.tables.entry(table.id).or_default();
            new.truncate(width);
            match (at, action) {
                (Some(at), Action::Delete) => drop(rows.remove(at)),
                (Some(at), _) => rows[at] = new,
                (None, _) => rows.push(new),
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

    fn check_nulls(&self, table: &TableRef, row: &[Datum]) -> Result<()> {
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
        Ok(())
    }

    /// The row but the one at `at` that has the primary key of `row`.
    fn clash(&self, table: &TableRef, row: &[Datum], at: Option<usize>) -> Option<usize> {
        if table.primary_key.is_empty() {
            return None;
        }
        let key: Vec<Datum> = table.primary_key.iter().map(|&i| row[i].clone()).collect();
        let rows = self.tables.get(&table.id).map_or(&[][..], Vec::as_slice);
        rows.iter().enumerate().position(|(i, r)| {
            Some(i) != at
                && same(
                    &table
                        .primary_key
                        .iter()
                        .map(|&i| r[i].clone())
                        .collect::<Vec<_>>(),
                    &key,
                )
        })
    }

    /// `NOT NULL` and the primary key's uniqueness, as Postgres checks them per row.
    fn check(&self, table: &TableRef, row: &[Datum], at: Option<usize>) -> Result<()> {
        self.check_nulls(table, row)?;
        if self.clash(table, row, at).is_some() {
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
