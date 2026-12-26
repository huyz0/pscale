//! `ADD COLUMN` (`ATExecAddColumn`): the rows that are there stay as they are, and read with what the
//! column's default gives them now. Only a default that gives each row another value writes them.

use pscale_exec::types::Datum;
use pscale_sql::utility::{Expression, WrittenColumn, is_system_column};
use pscale_sql::{ColumnDef, Identity, SqlState, TableDef};
use pscale_store::{StoreError, Txn};
use pscale_txn::TxnError;

use super::{Change, find_column};
use crate::define::{Notice, error};
use crate::sequence::default_text;
use crate::snapshot::Snapshot;
use crate::stored::{ADDED, At, corrupt, id_datum};
use crate::table::Table;
use crate::{Database, Error};

/// What the rows that are there have in a new column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fill {
    /// All the same: the row of that one column.
    Same(Box<[u8]>),
    /// Each what the default gives for it.
    Each,
}

/// A new column that every row is to be given a value of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filled {
    /// The column by ordinal.
    pub column: usize,
    /// What gives the values, whatever its default is by now.
    pub default: Option<String>,
    /// Or the sequence that does.
    pub identity: Option<Identity>,
}

/// The row of one column that is null.
const NULL: [u8; 3] = [1, 0, 1];

/// The most bytes that the rows from before may lack together, as many as a row has: every reader
/// makes such rows, and the catalog keeps the values in memory.
const MOST_LACKED: usize = 1 << 20;

/// The most of all tables of a database together, which its catalog has in memory.
const MOST_OF_ALL: usize = 16 << 20;

impl Database {
    /// Column `at` of `table` is dropped: what the rows without it lack is null from now on.
    pub(super) fn forget_added(&self, txn: &Txn, table: &Table, at: usize) -> Result<(), Error> {
        let short = table.rows.short.as_ref();
        match short.is_some_and(|s| s.may_lack(at)) {
            true => self.put_added(txn, table.def.id, at, Some(&NULL)),
            false => Ok(()),
        }
    }

    /// No row of table `id` lacks one of its first `width` columns from now on.
    pub(crate) async fn forget_added_before(
        &self,
        txn: &Txn,
        id: u32,
        width: usize,
    ) -> Result<(), Error> {
        for row in ADDED
            .all(txn, self.id(), At::Latest, Some(id))
            .await?
            .iter()
        {
            if matches!(row[1], Datum::Int4(at) if usize::try_from(at).is_ok_and(|at| at < width)) {
                txn.write(&ADDED.key(self.id(), &row)?, None)?;
            }
        }
        Ok(())
    }

    /// Notes what rows without column `at` of `table` read as there; `None` if none is without it.
    pub(super) fn put_added(
        &self,
        txn: &Txn,
        table: u32,
        at: usize,
        value: Option<&[u8]>,
    ) -> Result<(), Error> {
        let row = [
            id_datum(table),
            Datum::Int4(i32::try_from(at).map_err(|_| corrupt())?),
            value.map_or(Datum::Null, |v| Datum::Bytea(v.into())),
        ];
        ADDED.put(txn, self.id(), &row)
    }
}

impl Change<'_> {
    pub(super) async fn add_column(
        &mut self,
        table: &Table,
        written: &WrittenColumn,
        if_not_exists: bool,
    ) -> Result<(), Error> {
        let (db, txn, def) = (self.db, self.txn, &*table.def);
        let name = written.name();
        if is_system_column(name) {
            let e = format!("column name \"{name}\" conflicts with a system column name");
            return Err(error(SqlState::DUPLICATE_COLUMN, e));
        }
        if find_column(def, name, "alter")?.is_some() {
            let e = format!(
                "column \"{name}\" of relation \"{}\" already exists",
                def.name
            );
            if !if_not_exists {
                return Err(error(SqlState::DUPLICATE_COLUMN, e));
            }
            self.notices.push(Notice {
                code: "42701",
                ..Notice::plain(format!("{e}, skipping"))
            });
            return Ok(());
        }
        db.have_schemas(txn, self.of.added_schema(written)).await?;
        let added = self.of.added_column(written, def)?;
        self.made.extend(added.constraints);
        let at = def.columns.len();
        let mut new = def.clone();
        new.columns.push(added.column);
        let mut sequence = None;
        if let Some(s) = added.sequence.as_ref().filter(|_| self.follow.is_none()) {
            let place = (&*def.schema, &*def.name, name);
            sequence = Some(db.sequence_of(txn, s, place, self.by.path).await?);
        }
        db.put_column(txn, self.id, at, &new.columns[at])?;
        db.put_table(
            txn,
            (self.id, &def.schema, &def.name),
            at + 1,
            (
                table.primary_key_id,
                table.primary_key_name.as_deref(),
                &table.rows.primary_key,
            ),
        )?;
        if !self.divided {
            db.put_added(txn, self.id, at, Some(&NULL))?;
        }
        let column = &mut new.columns[at];
        if let Some((mut s, state)) = sequence {
            db.begin_state(txn, &mut s, state, self.by.own)?;
            let owner = s.owner.get_or_insert_default();
            owner.table = self.id;
            match owner.identity {
                Some(always) => {
                    let sequence = s.id;
                    column.identity = Some(Identity { always, sequence });
                }
                None => column.default = Some(default_text(s.id)),
            }
            db.put_sequence(txn, &s, None)?;
        }
        if let Some(of) = self.follow.as_ref().filter(|_| added.sequence.is_some()) {
            // The numbers are the parent's.
            let of = of.after.def.columns.get(at).ok_or_else(corrupt)?;
            (column.default, column.identity) = (of.default.clone(), of.identity);
        }
        if let Some(e) = &added.default {
            column.default = self.default_of(e, column)?;
        }
        if new.columns[at].default.is_some() {
            self.uses(def, &new).await?;
            db.put_column(txn, self.id, at, &new.columns[at])?;
        }
        match self.divided {
            true => Ok(()),
            false => self.fill(&new, at).await,
        }
    }

    fn default_of(&self, e: &Expression, column: &ColumnDef) -> Result<Option<String>, Error> {
        let under = (self.by.style, self.by.now);
        Ok(self.of.default_text(e, column, under)?)
    }

    /// Gives the rows that are there a value of column `at`, the new one of `def`.
    async fn fill(&mut self, def: &TableDef, at: usize) -> Result<(), Error> {
        let column = &def.columns[at];
        let fill = match (&column.identity, &column.default) {
            (Some(_), _) => Fill::Each,
            (None, Some(_)) => (self.by.value)(column)?,
            (None, None) => Fill::Same(NULL.into()),
        };
        let is_null = fill == Fill::Same(NULL.into());
        match fill {
            Fill::Same(value) if !is_null => {
                let before = def.short.as_ref().map_or(0, |s| s.growth());
                if before + value.len() > MOST_LACKED {
                    return Err(StoreError::from(TxnError::RowTooLarge).into());
                }
                // A few bytes are not worth a look at all tables.
                if value.len() > 1024 {
                    let all = Snapshot::newest(self.txn, self.db).await?;
                    let lacked = all.tables().filter_map(|t| t.rows.short.as_ref());
                    if lacked.map(|s| s.growth()).sum::<usize>() + value.len() > MOST_OF_ALL {
                        let e = "the values that rows from before added columns lack are more than 16 MB";
                        return Err(error(SqlState::PROGRAM_LIMIT_EXCEEDED, e.into()));
                    }
                }
                return self.db.put_added(self.txn, self.id, at, Some(&value));
            }
            Fill::Same(_) => {}
            Fill::Each => {
                self.db.put_added(self.txn, self.id, at, None)?;
                self.out.filled.push(Filled {
                    column: at,
                    default: column.default.clone(),
                    identity: column.identity,
                });
            }
        }
        if column.not_null {
            self.out.not_null.push(at);
        }
        Ok(())
    }
}
