//! The pass over the rows of a table that an `ALTER TABLE` tests or writes (`ATRewriteTable`): what they
//! are to be is computed by the executor, as the new row of an `UPDATE` is.

use std::pin::pin;
use std::sync::Arc;

use pscale_catalog::entry::row_key;
use pscale_catalog::{Altered, Cast, Rewritten, Table, Violation, key, key_text};
use pscale_exec::batch::{Batch, Column};
use pscale_exec::divide::hash;
use pscale_exec::func::quote_ident;
use pscale_exec::plan::TableRef;
use pscale_exec::row::{Lacked, Short, decode_into, encode};
use pscale_exec::types::{Datum, Field};
use pscale_sql::plan::program::{Write, WriteKind};
use pscale_sql::plan::table_ref;
use pscale_sql::{ColumnDef, SqlError, SqlState, TableDef};
use pscale_store::{At, Chunk};
use pscale_txn::{RowOp, RowOps};

use super::moved::Moved;
use crate::error::{Failure, Result};
use crate::pace::Pace;
use crate::run::Statement;
use crate::written::Written;

/// Room for rows that a write's recheck is to read.
fn changed(st: &Statement) -> Result<Written> {
    let mut rows = Written::new(st);
    // The one that they are joined to, which is none.
    rows.push(Vec::new())?;
    Ok(rows)
}

/// About the most bytes of rows that are read, or written, at once.
const PIECE: usize = 256 << 10;

/// What gives the columns whose types change their values.
pub(super) struct Casting<'a> {
    pub(super) st: Statement,
    pub(super) write: Arc<Write>,
    pub(super) casts: &'a [Cast],
}

/// The table before `r` with a column more for each cast, of its type, and the assignments that give
/// them the values.
pub(super) fn retyping(r: &Rewritten) -> (TableDef, String) {
    let mut def = (*r.from.def).clone();
    def.checks = Vec::new();
    let mut set = Vec::with_capacity(r.casts.len());
    for (i, c) in r.casts.iter().enumerate() {
        // No name that somebody typed begins like this.
        let name = format!("\u{1}{i}");
        set.push(format!("{} = ({})", quote_ident(&name), c.values));
        def.columns.push(ColumnDef {
            name: name.into(),
            ty: c.ty,
            not_null: false,
            old_nulls: false,
            default: None,
            identity: None,
            stats: None,
        });
    }
    (def, set.join(", "))
}

/// `table` with the checks alone that its rows are tested for, in the order in which they were added,
/// its new `NOT NULL`s not yet to be relied on, and the defaults that fill its new columns.
pub(super) fn tested(table: &Table, altered: &Altered) -> TableDef {
    let mut def = (*table.def).clone();
    let checks = std::mem::take(&mut def.checks);
    let one = |id: &u32| checks.iter().find(|c| c.id == *id).cloned();
    def.checks = altered.checks.iter().filter_map(one).collect();
    for at in never_null(table, altered) {
        def.columns[at].not_null = false;
    }
    for c in &mut def.columns {
        // One that is always generated cannot be assigned.
        c.identity = None;
        // A row id may be given only once the row is tested.
        c.not_null &= !c.is_hidden();
    }
    for f in &altered.filled {
        let c = &mut def.columns[f.column];
        (c.default, c.identity) = (f.default.clone(), f.identity);
    }
    def
}

/// The columns that are looked at for nulls: the new ones among those that may have none, or all if
/// values change.
fn never_null(table: &Table, altered: &Altered) -> Vec<usize> {
    match &altered.rewritten {
        Some(r) if !r.casts.is_empty() => {
            let all = table.def.columns.iter().enumerate();
            let is = |(_, c): &(usize, &ColumnDef)| c.not_null && !c.is_hidden();
            all.filter(is).map(|(at, _)| at).collect()
        }
        _ => altered.not_null.clone(),
    }
}

/// A pass over all rows of a table.
pub(super) struct Pass<'a> {
    st: &'a Statement,
    /// The table as it is to be.
    table: &'a Table,
    altered: &'a Altered,
    /// It with what the rows are tested for, and the write that says so.
    tested: (&'a TableDef, &'a Write),
    casting: Option<Casting<'a>>,
    moved: Option<Moved<'a>>,
    /// The rows as they are stored, those that lack columns and are given values too.
    from: TableRef,
    /// The same with the columns that take the casts' values.
    casts: Option<TableRef>,
    /// The table with the rows that the casts leave.
    to: TableRef,
    not_null: Vec<usize>,
    /// The first error of a row that is told only if no two rows have one key, which Postgres finds
    /// first where it only makes an index.
    late: Option<Failure>,
    batch: Batch,
    row: Vec<Datum>,
    key: Vec<u8>,
    value: Vec<u8>,
    ops: RowOps,
}

/// Rows that lack columns whose values are still to come have nulls there.
fn filling(table: &TableRef) -> TableRef {
    let mut out = table.clone();
    out.short = out.short.map(|s| Arc::new(s.filling()));
    out
}

impl<'a> Pass<'a> {
    pub(super) fn new(
        st: &'a Statement,
        table: &'a Table,
        altered: &'a Altered,
        tested: (&'a TableDef, &'a Write),
        casting: Option<Casting<'a>>,
    ) -> Result<Self> {
        let from = altered.rewritten.as_ref().map_or(table, |r| &*r.from);
        let casts = match &casting {
            None => None,
            Some(c) => {
                let mut of = table_ref(&retyping(altered.rewritten.as_ref().ok_or_else(lost)?).0)?;
                let lacked = vec![Lacked::Null; c.casts.len()];
                of.heap = from.rows.stored_under()?;
                of.short = Some(Arc::new(Short::new(from.rows.columns.len(), lacked)?));
                Some(of)
            }
        };
        let moved = altered.rewritten.as_ref().and_then(|r| r.moved.as_deref());
        let moved = moved.map(|map| Moved::new(map, &from.rows.columns, &table.rows.columns));
        Ok(Pass {
            moved: moved.transpose()?,
            st,
            table,
            altered,
            tested,
            casting,
            from: filling(&from.rows),
            casts,
            to: filling(&table.rows),
            not_null: never_null(table, altered),
            late: None,
            batch: Batch::empty(),
            row: Vec::new(),
            key: Vec::new(),
            value: Vec::new(),
            ops: RowOps::default(),
        })
    }

    /// Reads the newest rows and tests them; and writes them, if they change.
    pub(super) async fn run(&mut self) -> Result<()> {
        let st = self.st;
        let at = st
            .stop
            .unless(pin!(st.txn.at_all(self.table.groups(), Vec::new)))
            .await?;
        let mut prefix = Vec::with_capacity(key::PREFIX);
        key::begin(
            &mut prefix,
            st.db,
            self.table.def.id,
            self.from.stored_under()?,
        );
        let (start, end) = key::all(&prefix);
        let mut chunk = Chunk::new();
        loop {
            let (start, end) = (start.as_ref(), end.as_ref());
            let read = at.scan_latest(start.map(|v| &**v), end.map(|v| &**v), &mut chunk);
            st.stop.unless(pin!(read)).await?;
            let mut next = 0;
            while next < chunk.len() {
                // Those of a chunk may be many times longer with what they lack.
                let (mut rows, mut bytes) = (changed(st)?, 0);
                while next < chunk.len() && bytes < PIECE {
                    let mut row = self.from.whole(chunk.row(next).1.to_vec())?;
                    if let Some(moved) = &mut self.moved {
                        row = moved.row(&row)?;
                    }
                    row = match &self.casts {
                        Some(with) => with.whole(row)?,
                        None => self.to.whole(row)?,
                    };
                    (bytes, next) = (bytes + row.len(), next + 1);
                    rows.push(row)?;
                }
                if self.casting.is_some() {
                    rows = self.cast(rows)?;
                }
                self.test(&at, rows).await?;
            }
            if !chunk.more() {
                return self.late.take().map_or(Ok(()), Err);
            }
        }
    }

    /// The rows with the values of their new types.
    fn cast(&mut self, rows: Written) -> Result<Written> {
        let casting = self.casting.as_ref().ok_or_else(lost)?;
        let query = casting.write.recheck.as_ref().ok_or_else(lost)?;
        let WriteKind::Update(set) = &casting.write.kind else {
            return Err(lost().into());
        };
        let had = self.from.columns.len();
        let width = had + casting.casts.len();
        let fields: &[Field] = &self.to.columns[..had];
        let mut out = changed(self.st)?;
        let mut run = casting.st.run(query, rows)?;
        run.all();
        let mut pace = Pace::new(query, &self.st.node);
        while pace.step(&mut run, &mut self.batch)? {
            for i in 0..self.batch.rows() {
                self.batch.row_into(i, |_| true, &mut self.row);
                let values = self.row.split_off(width);
                for (c, v) in set.iter().zip(values) {
                    let cast = &casting.casts[*c - had];
                    self.row[cast.column] = v;
                }
                let mut row = Vec::new();
                encode(&self.row[..had], fields, &mut row)?;
                out.push(self.to.whole(row)?)?;
            }
        }
        Ok(out)
    }

    /// Tests rows of the table as it is to be, and writes them if they change.
    async fn test(&mut self, at: &At<'_>, rows: Written) -> Result<()> {
        let query = self.tested.1.recheck.as_ref().ok_or_else(lost)?;
        let WriteKind::Update(set) = &self.tested.1.kind else {
            return Err(lost().into());
        };
        let of = &self.table.def;
        let width = of.columns.len();
        let rewritten = self.altered.rewritten.as_ref();
        let filled = !self.altered.filled.is_empty();
        let writes = rewritten.is_some() || filled;
        let waits = rewritten.is_some_and(|r| r.casts.is_empty()) && !filled;
        // One that the rows as they were did not have.
        let had = rewritten.is_none_or(|r| r.from.has_row_id());
        let row_id = self.table.row_id().filter(|_| !had);
        let mut run = self.st.run(query, rows)?;
        run.all();
        let mut pace = Pace::new(query, &self.st.node);
        while pace.step(&mut run, &mut self.batch)? {
            for i in 0..self.batch.rows() {
                let share = self.altered.share.as_ref();
                let wanted = |c: usize| {
                    let of_share = share.is_some_and(|(by, _)| by.contains(&c));
                    writes || c >= width || of_share || self.not_null.contains(&c)
                };
                self.batch.row_into(i, wanted, &mut self.row);
                let check = self.tested.1.checked.then(|| self.row.pop()).flatten();
                let values = self.row.split_off(width);
                for (c, v) in set.iter().zip(values) {
                    self.row[*c] = v;
                }
                if let Some(e) = self.broken(check)? {
                    if !waits {
                        return Err(e);
                    }
                    self.late.get_or_insert(e);
                }
                if !writes {
                    continue;
                }
                if let Some(id) = row_id {
                    self.row[id] = Datum::Int8(self.st.tenure.next_row_id());
                }
                if self.late.is_none() || !self.key_has_null() {
                    self.write(rewritten.is_some_and(|r| r.rekeyed))?;
                }
                if self.ops.bytes() >= PIECE {
                    self.flush(at).await?;
                }
            }
            self.flush(at).await?;
        }
        Ok(())
    }

    fn key_has_null(&self) -> bool {
        let mut key = self.table.rows.primary_key.iter();
        key.any(|c| self.row[*c].is_null())
    }

    /// What is wrong with the row at hand, given the number of a `CHECK` that it breaks.
    fn broken(&self, check: Option<Datum>) -> Result<Option<Failure>> {
        let of = &self.table.def;
        let broken = |code, message, column: Option<&str>, constraint: Option<&str>| {
            Ok(Some(Failure::from(Violation {
                error: SqlError::new(code, message),
                schema: of.schema.clone(),
                table: of.name.clone(),
                column: column.map(Into::into),
                constraint: constraint.map(Into::into),
            })))
        };
        if let Some(c) = self.not_null.iter().find(|c| self.row[**c].is_null()) {
            let (name, of) = (&*of.columns[*c].name, &of.name);
            let e = format!("column \"{name}\" of relation \"{of}\" contains null values");
            return broken(SqlState::NOT_NULL_VIOLATION, e, Some(name), None);
        }
        if let Some(Datum::Int4(check)) = check {
            let check = usize::try_from(check).ok();
            let check = check.and_then(|i| self.tested.0.checks.get(i));
            let (name, of) = (check.map_or("", |c| &c.name), &of.name);
            let e =
                format!("check constraint \"{name}\" of relation \"{of}\" is violated by some row");
            return broken(SqlState::CHECK_VIOLATION, e, None, Some(name));
        }
        if let Some((by, share)) = &self.altered.share
            && !share.has(hash(by.iter().map(|c| &self.row[*c]))?)
        {
            let e = format!(
                "partition constraint of relation \"{}\" is violated by some row",
                of.name
            );
            return broken(SqlState::CHECK_VIOLATION, e, None, None);
        }
        Ok(None)
    }

    /// Adds the write of the row at hand; under a new key only if no other row has it.
    fn write(&mut self, alone: bool) -> Result<()> {
        for (c, v) in self.table.def.columns.iter().zip(&mut self.row) {
            if c.is_hidden() && !c.not_null {
                *v = Datum::Null;
            }
        }
        let rows = &self.table.rows;
        row_key(&mut self.key, self.st.db, rows, &self.row)?;
        self.value.clear();
        encode(&self.row, &rows.columns, &mut self.value)?;
        self.ops.push(match alone {
            true => RowOp::Fresh(&self.key, &self.value),
            false => RowOp::Put(&self.key, &self.value),
        });
        Ok(())
    }

    async fn flush(&mut self, at: &At<'_>) -> Result<()> {
        if self.ops.is_empty() {
            return Ok(());
        }
        // The table is locked, so no row waits or has changed.
        let (view, ops) = (self.st.view, &self.ops);
        let put = async { Ok::<_, Failure>(at.run_rows(view, ops, 0).await) };
        let (done, r) = self.st.stop.unless(pin!(put)).await?;
        r?;
        if done < self.ops.len() {
            return Err(self.duplicate(done)?);
        }
        self.ops.clear();
        Ok(())
    }

    /// Another row has the key of the row that write `at` is of.
    #[cold]
    fn duplicate(&self, at: usize) -> Result<Failure> {
        let RowOp::Fresh(_, value) = self.ops.get(at) else {
            return Err(lost().into());
        };
        let (rows, of) = (&self.table.rows, &self.table.def);
        let all = vec![true; rows.columns.len()];
        let columns = rows.columns.iter().map(|f| Column::with_capacity(f.ty, 1));
        let mut columns = columns.collect::<pscale_exec::Result<Vec<_>>>()?;
        decode_into(value, &rows.columns, &all, &mut columns)?;
        let row: Vec<Datum> = columns.iter().map(|c| c.datum(0)).collect();
        // A partition may have the key of its parent before it is named.
        let parent = { self.table.part.as_ref() }.and_then(|p| self.st.catalog.by_id(p.parent));
        let name = [Some(self.table), parent.map(|p| &**p)]
            .into_iter()
            .flatten();
        let name = { name }.find_map(|t| t.primary_key_name.as_deref());
        let name = name.unwrap_or_default();
        let e = format!("could not create unique index \"{name}\"");
        let key = key_text(rows, &rows.primary_key, &row, &self.st.style);
        Ok(Violation {
            error: SqlError::new(SqlState::UNIQUE_VIOLATION, e)
                .with_detail(format!("{key} is duplicated.")),
            schema: of.schema.clone(),
            table: of.name.clone(),
            column: None,
            constraint: Some(name.into()),
        }
        .into())
    }
}

fn lost() -> SqlError {
    SqlError::internal("an UPDATE without its test")
}
