//! `INSERT`, `UPDATE` and `DELETE`: the rows a write's source yields, locked, checked against the
//! table's constraints and written with their index entries (`nodeModifyTable.c`).

use pscale_catalog::entry::{index_entry, row_key};
use pscale_catalog::{Table, Violation, key_text};
use pscale_exec::batch::Batch;
use pscale_exec::row::encode;
use pscale_exec::scalar::array;
use pscale_exec::scalar::ops::output;
use pscale_exec::types::Datum;
use pscale_exec::types::array::ArrayRef;
use pscale_sql::plan::program::{Write, WriteKind};
use pscale_sql::{SqlError, SqlState};
use pscale_txn::{Current, Insert, LockMode};

use crate::error::{Failure, Result, concurrent_update};
use crate::run::{Statement, Written, is_long, step};

/// The table of a write, and how its rows are keyed.
struct Target<'a> {
    st: &'a Statement,
    table: &'a Table,
    /// The columns that a primary key or a unique index has.
    keyed: Vec<usize>,
    /// The rows written, encoded, when `RETURNING` reads them.
    written: Option<Written>,
}

/// Runs `w`; returns how many rows it wrote and, for `RETURNING`, those rows.
pub(crate) async fn write(
    st: &Statement,
    w: &Write,
    table: &Table,
) -> Result<(u64, Option<Written>)> {
    let mut keyed = table.rows.primary_key.clone();
    for i in table.indexes.iter().filter(|i| i.unique) {
        keyed.extend(&i.columns);
    }
    let mut t = Target {
        st,
        table,
        keyed,
        written: w.returning.is_some().then(|| Written::new(st)),
    };
    let mut run = st.run(&w.source, Written::new(st))?;
    let (mut batch, mut count) = (Batch::empty(), 0);
    let long = is_long(&w.source);
    while step(&mut run, &mut batch, long)? {
        for i in 0..batch.rows() {
            let row = batch.row(i);
            let done = match &w.kind {
                WriteKind::Insert => t.insert(row).await?,
                WriteKind::Update(columns) => t.update(row, columns, w).await?,
                WriteKind::Delete => t.delete(row, w).await?,
            };
            count += u64::from(done);
        }
    }
    Ok((count, t.written))
}

impl Target<'_> {
    async fn insert(&mut self, mut row: Vec<Datum>) -> Result<bool> {
        if self.table.has_row_id() {
            self.put_row_id(&mut row);
        }
        self.check_nulls(&row)?;
        let mut value = Vec::new();
        encode(&row, &self.table.rows.columns, &mut value)?;
        let mut key = self.key(&row)?;
        while !self.claim(&key, &value).await? {
            if !self.table.has_row_id() {
                return Err(self.primary_key_taken(&row));
            }
            // An id from before a restart with the clock set back: the next one.
            self.put_row_id(&mut row);
            value.clear();
            encode(&row, &self.table.rows.columns, &mut value)?;
            key = self.key(&row)?;
        }
        self.index(None, Some((&row, &key))).await?;
        self.keep(value)?;
        Ok(true)
    }

    async fn update(&mut self, row: Vec<Datum>, columns: &[usize], w: &Write) -> Result<bool> {
        let width = self.table.rows.columns.len();
        let (mut old, mut new) = split(row, width, columns);
        let mode = self.mode(&old, &new);
        let mut key = self.key(&old)?;
        match self.lock(&key, mode).await? {
            Current::Same => {}
            Current::Deleted | Current::SelfModified => return Ok(false),
            Current::Changed(now) => {
                let Some(row) = self.recheck(&now, w).await? else {
                    return Ok(false);
                };
                (old, new) = split(row, width, columns);
                key = now.into();
                if mode != LockMode::Update && self.mode(&old, &new) == LockMode::Update {
                    let locked = self.st.txn.lock_object(&key, LockMode::Update);
                    self.st.stop.unless(locked).await?;
                }
            }
        }
        self.check_nulls(&new)?;
        let mut value = Vec::new();
        encode(&new, &self.table.rows.columns, &mut value)?;
        let to = self.key(&new)?;
        if to == key {
            self.st.txn.write(&key, Some(&value))?;
            if self.mode(&old, &new) == LockMode::Update {
                self.st.txn.note_move(&key, &key)?;
            }
        } else {
            if !self.claim(&to, &value).await? {
                return Err(self.primary_key_taken(&new));
            }
            self.st.txn.write(&key, None)?;
            self.st.txn.note_move(&key, &to)?;
        }
        self.index(Some((&old, &key)), Some((&new, &to))).await?;
        self.keep(value)?;
        Ok(true)
    }

    async fn delete(&mut self, mut row: Vec<Datum>, w: &Write) -> Result<bool> {
        let mut key = self.key(&row)?;
        match self.lock(&key, LockMode::Update).await? {
            Current::Same => {}
            Current::Deleted | Current::SelfModified => return Ok(false),
            Current::Changed(now) => {
                let Some(new) = self.recheck(&now, w).await? else {
                    return Ok(false);
                };
                (row, key) = (new, now.into());
            }
        }
        self.st.txn.write(&key, None)?;
        self.index(Some((&row, &key)), None).await?;
        if self.written.is_some() {
            let mut value = Vec::new();
            encode(&row, &self.table.rows.columns, &mut value)?;
            self.keep(value)?;
        }
        Ok(true)
    }

    /// Writes the entries of `new` and removes those of `old`, each a row and its key.
    async fn index(
        &self,
        old: Option<(&[Datum], &[u8])>,
        new: Option<(&[Datum], &[u8])>,
    ) -> Result<()> {
        let (db, rows) = (self.st.db, &self.table.rows);
        let (mut from, mut from_value) = (Vec::new(), Vec::new());
        let (mut to, mut to_value) = (Vec::new(), Vec::new());
        for i in &self.table.indexes {
            let entry = |k: &mut Vec<u8>, v: &mut Vec<u8>, r: Option<(&[Datum], &[u8])>| {
                r.map(|(row, key)| index_entry(k, v, db, rows, i, row, key))
                    .transpose()
            };
            let had = entry(&mut from, &mut from_value, old)?;
            let has = entry(&mut to, &mut to_value, new)?;
            let same = had.is_some() && has.is_some() && from == to;
            if same && from_value == to_value {
                continue;
            }
            if let (Some(alone), Some((row, _))) = (has, new) {
                if alone && same {
                    // The row's key changed under it: whoever inserts the same key waits.
                    self.lock_entry(&to).await?;
                }
                if !alone || same {
                    self.st.txn.write(&to, Some(&to_value))?;
                } else if !self.claim(&to, &to_value).await? {
                    return Err(self.taken(&i.name, &i.columns, row));
                }
            }
            if let (Some(alone), false) = (had, same) {
                if alone {
                    // Whoever inserts the same key waits for this row's fate.
                    self.lock_entry(&from).await?;
                }
                self.st.txn.write(&from, None)?;
            }
        }
        Ok(())
    }

    /// Locks a unique index's entry, before it is written other than by [`Self::claim`].
    async fn lock_entry(&self, entry: &[u8]) -> Result<()> {
        let locked = self.st.txn.lock_object(entry, LockMode::Update);
        self.st.stop.unless(locked).await
    }

    fn key(&self, row: &[Datum]) -> Result<Vec<u8>> {
        let mut key = Vec::new();
        row_key(&mut key, self.st.db, &self.table.rows, row)?;
        Ok(key)
    }

    /// Inserts under a key that one row may have; false if another has it.
    async fn claim(&self, key: &[u8], value: &[u8]) -> Result<bool> {
        let insert = async {
            let r = self.st.txn.insert_unique(key, value).await;
            r.map_err(Failure::from)
        };
        Ok(self.st.stop.unless(insert).await? == Insert::Inserted)
    }

    async fn lock(&self, key: &[u8], mode: LockMode) -> Result<Current> {
        let lock = async {
            let r = self.st.txn.lock_current(self.st.view, key, mode).await;
            r.map_err(concurrent_update)
        };
        self.st.stop.unless(lock).await
    }

    /// `HeapDetermineColumnsInfo`: a row lock that lets others refer to the row suffices unless a
    /// key column changes.
    fn mode(&self, old: &[Datum], new: &[Datum]) -> LockMode {
        if self.keyed.iter().any(|c| old[*c] != new[*c]) {
            LockMode::Update
        } else {
            LockMode::NoKeyUpdate
        }
    }

    /// `EvalPlanQual`: the row as it is now under `key`, if it still passes the statement's
    /// conditions, with the values computed from it.
    async fn recheck(&self, key: &[u8], w: &Write) -> Result<Option<Vec<Datum>>> {
        let now = self
            .st
            .txn
            .read_latest(key, |r| r.map(<[u8]>::to_vec))
            .await?;
        let (Some(now), Some(query)) = (now, &w.recheck) else {
            return Ok(None);
        };
        let mut changed = Written::new(self.st);
        changed.push(now)?;
        let mut run = self.st.run(query, changed)?;
        let mut batch = Batch::empty();
        while step(&mut run, &mut batch, is_long(query))? {
            // The first, if a join gives several: which one is not defined.
            if batch.rows() > 0 {
                return Ok(Some(batch.row(0)));
            }
        }
        Ok(None)
    }

    fn put_row_id(&self, row: &mut [Datum]) {
        if let Some(last) = row.last_mut() {
            *last = Datum::Int8(self.st.node.next_row_id());
        }
    }

    fn keep(&mut self, value: Vec<u8>) -> Result<()> {
        match &mut self.written {
            Some(all) => all.push(value),
            None => Ok(()),
        }
    }

    fn violation(
        &self,
        error: SqlError,
        column: Option<&str>,
        constraint: Option<&str>,
    ) -> Failure {
        Violation {
            error,
            schema: self.table.def.schema.clone(),
            table: self.table.def.name.clone(),
            column: column.map(Into::into),
            constraint: constraint.map(Into::into),
        }
        .into()
    }

    fn primary_key_taken(&self, row: &[Datum]) -> Failure {
        let name = self.table.primary_key_name.as_deref().unwrap_or_default();
        self.taken(name, &self.table.rows.primary_key, row)
    }

    /// `_bt_check_unique`.
    fn taken(&self, name: &str, columns: &[usize], row: &[Datum]) -> Failure {
        let key = key_text(&self.table.rows, columns, row, &self.st.style);
        let e = SqlError::new(
            SqlState::UNIQUE_VIOLATION,
            format!("duplicate key value violates unique constraint \"{name}\""),
        )
        .with_detail(format!("{key} already exists."));
        self.violation(e, None, Some(name))
    }

    /// `ExecConstraints`.
    fn check_nulls(&self, row: &[Datum]) -> Result<()> {
        let columns = &self.table.def.columns;
        let bad = columns
            .iter()
            .zip(row)
            .find(|(c, v)| c.not_null && v.is_null());
        let Some((c, _)) = bad else {
            return Ok(());
        };
        let e = SqlError::new(
            SqlState::NOT_NULL_VIOLATION,
            format!(
                "null value in column \"{}\" of relation \"{}\" violates not-null constraint",
                c.name, self.table.def.name
            ),
        )
        .with_detail(format!("Failing row contains {}.", self.shown(row)));
        Err(self.violation(e, Some(&c.name), None))
    }

    /// `ExecBuildSlotValueDescription`: each value cut to 64 bytes.
    fn shown(&self, row: &[Datum]) -> String {
        let mut out = String::from("(");
        for (c, v) in self.table.def.columns.iter().zip(row) {
            if c.is_hidden() {
                continue;
            }
            if out.len() > 1 {
                out.push_str(", ");
            }
            let mut one = String::new();
            match v {
                Datum::Null => one.push_str("null"),
                Datum::Array(b) => {
                    ArrayRef::new(b)
                        .iter()
                        .for_each(|a| array::output(a, &self.st.style, 64, &mut one));
                }
                v => output(v, &self.st.style, &mut one),
            }
            if one.len() > 64 {
                one.truncate(one.floor_char_boundary(64));
                one.push_str("...");
            }
            out.push_str(&one);
        }
        out.push(')');
        out
    }
}

/// An update's source row as the old row and the new one.
fn split(mut row: Vec<Datum>, width: usize, columns: &[usize]) -> (Vec<Datum>, Vec<Datum>) {
    let values = row.split_off(width);
    let mut new = row.clone();
    for (c, v) in columns.iter().zip(values) {
        new[*c] = v;
    }
    (row, new)
}
