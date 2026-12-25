//! The catalog's own tables: ordinary rows, in the format of every other row, under ids no
//! user table has.
//!
//! The columns are a stored format. A change raises [`FORMAT`], which the version row carries;
//! a database of another format is refused when it is opened.

use std::ops::Bound;

use pscale_exec::batch::Column;
use pscale_exec::row::{self, Decoder};
use pscale_exec::types::{Datum, Field, SqlType, TypeKind};
use pscale_exec::{ExecError, SqlState};
use pscale_store::{Chunk, Txn};
use pscale_txn::View;

use crate::Error;
use crate::key;

/// The first id of a user's table or index, as Postgres's `FirstNormalObjectId`.
pub(crate) const FIRST_ID: u32 = 16_384;

/// The format of the tables below.
pub(crate) const FORMAT: i32 = 2;

/// One of the catalog's tables.
pub(crate) struct System {
    id: u32,
    /// How many of the first columns are its key.
    key: usize,
    columns: &'static [(&'static str, TypeKind)],
}

/// Every relation's name: what a creator inserts, so that two of one name conflict.
pub(crate) const RELATIONS: System = System {
    id: 1,
    key: 2,
    columns: &[
        ("schema", TypeKind::Text),
        ("name", TypeKind::Text),
        ("id", TypeKind::Int8),
        // The table of an index, or its own id.
        ("table_id", TypeKind::Int8),
    ],
};

/// Every table; and every id a dropped table or index had, which is never given again.
pub(crate) const TABLES: System = System {
    id: 2,
    key: 1,
    columns: &[
        ("id", TypeKind::Int8),
        ("dropped", TypeKind::Bool),
        ("schema", TypeKind::Text),
        ("name", TypeKind::Text),
        // How many columns it has, the hidden one included.
        ("width", TypeKind::Int4),
        // Null for a table keyed by its hidden row id, as the name is.
        ("primary_key_id", TypeKind::Int8),
        ("primary_key_name", TypeKind::Text),
        // Ordinals with commas between them.
        ("primary_key", TypeKind::Text),
    ],
};

/// Every table's columns; the hidden row id has an empty name.
pub(crate) const COLUMNS: System = System {
    id: 3,
    key: 2,
    columns: &[
        ("table_id", TypeKind::Int8),
        ("ordinal", TypeKind::Int4),
        ("name", TypeKind::Text),
        ("type", TypeKind::Int8),
        ("typmod", TypeKind::Int4),
        ("not_null", TypeKind::Bool),
        ("default", TypeKind::Text),
    ],
};

/// Every index but the primary keys.
pub(crate) const INDEXES: System = System {
    id: 4,
    key: 2,
    columns: &[
        ("table_id", TypeKind::Int8),
        ("id", TypeKind::Int8),
        ("name", TypeKind::Text),
        ("unique", TypeKind::Bool),
        // Made by a constraint of the table.
        ("constraint", TypeKind::Bool),
        ("columns", TypeKind::Text),
    ],
};

/// One row, written by every definition: its commit timestamp is the catalog's version.
pub(crate) const VERSION: System = System {
    id: 5,
    key: 1,
    columns: &[("one", TypeKind::Int4), ("format", TypeKind::Int4)],
};

/// The server's databases, in the directory's own database.
pub(crate) const DATABASES: System = System {
    id: 6,
    key: 1,
    columns: &[("name", TypeKind::Text), ("id", TypeKind::Int8)],
};

/// The groups of the databases that are not in group 1, beside them.
pub(crate) const ANCHORS: System = System {
    id: 7,
    key: 1,
    columns: &[("id", TypeKind::Int8), ("group", TypeKind::Int8)],
};

/// The groups of the tables that are not in their database's anchor group, beside [`TABLES`].
pub(crate) const PLACES: System = System {
    id: 8,
    key: 1,
    columns: &[("id", TypeKind::Int8), ("group", TypeKind::Int8)],
};

/// Every search index, beside [`INDEXES`]: a database made before there were any has no rows.
pub(crate) const SEARCHES: System = System {
    id: 9,
    key: 2,
    columns: &[
        ("table_id", TypeKind::Int8),
        ("id", TypeKind::Int8),
        ("name", TypeKind::Text),
        ("method", TypeKind::Text),
        ("class", TypeKind::Text),
        ("columns", TypeKind::Text),
        // Those given, as `m=16,ef_construction=64`.
        ("options", TypeKind::Text),
        // The number of the configuration under which `to_tsvector` reads the column, or null.
        ("config", TypeKind::Int8),
    ],
};

/// Every `CHECK` constraint: likewise.
pub(crate) const CHECKS: System = System {
    id: 10,
    key: 2,
    columns: &[
        ("table_id", TypeKind::Int8),
        ("id", TypeKind::Int8),
        ("name", TypeKind::Text),
        ("expression", TypeKind::Text),
        ("valid", TypeKind::Bool),
        ("no_inherit", TypeKind::Bool),
    ],
};

/// Every sequence: likewise.
pub(crate) const SEQUENCES: System = System {
    id: 11,
    key: 2,
    columns: &[
        // The table of the column whose it is, or 0.
        ("table_id", TypeKind::Int8),
        ("id", TypeKind::Int8),
        ("schema", TypeKind::Text),
        ("name", TypeKind::Text),
        ("ordinal", TypeKind::Int4),
        // `a` or `d` if that is an identity column, by when numbers are generated, or `n`.
        ("identity", TypeKind::Text),
        ("type", TypeKind::Int8),
        ("start", TypeKind::Int8),
        ("increment", TypeKind::Int8),
        ("min", TypeKind::Int8),
        ("max", TypeKind::Int8),
        ("cache", TypeKind::Int8),
        ("cycle", TypeKind::Bool),
        ("storage", TypeKind::Int8),
    ],
};

/// How far each sequence is, by its storage: the last number that may have been given out.
pub(crate) const STATES: System = System {
    id: 12,
    key: 1,
    columns: &[
        ("storage", TypeKind::Int8),
        ("last", TypeKind::Int8),
        ("called", TypeKind::Bool),
    ],
};

/// Every relation that an expression of a table names by its number.
pub(crate) const USES: System = System {
    id: 13,
    key: 3,
    columns: &[
        ("id", TypeKind::Int8),
        ("table_id", TypeKind::Int8),
        // A column's ordinal, whose default it is, or the id of a `CHECK`.
        ("part", TypeKind::Int8),
    ],
};

/// Every column that was added to a table, all of which are its last ones.
pub(crate) const ADDED: System = System {
    id: 14,
    key: 2,
    columns: &[
        ("table_id", TypeKind::Int8),
        ("ordinal", TypeKind::Int4),
        // What rows without it read as: a row of that one column. Null if every row was written.
        ("value", TypeKind::Bytea),
    ],
};

/// Every table whose rows were written anew: under what number they are stored since.
pub(crate) const HEAPS: System = System {
    id: 15,
    key: 1,
    columns: &[("table_id", TypeKind::Int8), ("heap", TypeKind::Int8)],
};

/// Every foreign key, by the table whose rows refer.
pub(crate) const FOREIGN: System = System {
    id: 16,
    key: 2,
    columns: &[
        ("table_id", TypeKind::Int8),
        ("id", TypeKind::Int8),
        ("name", TypeKind::Text),
        ("columns", TypeKind::Text),
        // The table referred to, its columns and the id of their key.
        ("of", TypeKind::Int8),
        ("keys", TypeKind::Text),
        ("index", TypeKind::Int8),
        ("full", TypeKind::Bool),
        // The letters of `pg_constraint`.
        ("on_update", TypeKind::Text),
        ("on_delete", TypeKind::Text),
        // The columns that `ON DELETE SET` is about, if not all.
        ("set", TypeKind::Text),
        ("deferrable", TypeKind::Bool),
        ("deferred", TypeKind::Bool),
        ("valid", TypeKind::Bool),
    ],
};

/// Where a scan reads.
#[derive(Clone, Copy)]
pub(crate) enum At {
    /// What a view sees.
    View(View),
    /// The newest committed rows and the transaction's own.
    Latest,
}

impl System {
    fn fields(&self) -> Vec<Field> {
        self.columns
            .iter()
            .map(|(n, kind)| Field::new(*n, SqlType::of(*kind), true))
            .collect()
    }

    /// The key of the row whose first columns are `values`.
    pub(crate) fn key(&self, db: u64, values: &[Datum]) -> Result<Vec<u8>, Error> {
        let mut out = Vec::with_capacity(64);
        key::begin(&mut out, db, self.id, 0);
        for v in &values[..self.key] {
            key::push(&mut out, v)?;
        }
        Ok(out)
    }

    /// The value of `row`.
    pub(crate) fn value(&self, row: &[Datum]) -> Result<Vec<u8>, Error> {
        let mut out = Vec::with_capacity(64);
        row::encode(row, &self.fields(), &mut out)?;
        Ok(out)
    }

    /// Writes `row`, whose object the transaction has locked or created.
    pub(crate) fn put(&self, txn: &Txn, db: u64, row: &[Datum]) -> Result<(), Error> {
        Ok(txn.write(&self.key(db, row)?, Some(&self.value(row)?))?)
    }

    /// The newest row with this key, the transaction's own first.
    pub(crate) async fn latest(
        &self,
        txn: &Txn,
        db: u64,
        key: &[Datum],
    ) -> Result<Option<Vec<Datum>>, Error> {
        let mut rows = Rows::new(self)?;
        let key = self.key(db, key)?;
        let found = txn.read_latest(&key, |v| v.map(|v| rows.push(v))).await?;
        found.transpose()?;
        rows.finish();
        Ok(rows.iter().next())
    }

    /// Every row in key order, or those whose key begins with the id `of`.
    pub(crate) async fn all(
        &self,
        txn: &Txn,
        db: u64,
        at: At,
        of: Option<u32>,
    ) -> Result<Rows, Error> {
        let mut prefix = Vec::with_capacity(2 * key::PREFIX);
        key::begin(&mut prefix, db, self.id, 0);
        if let Some(id) = of {
            key::push(&mut prefix, &id_datum(id))?;
        }
        let (start, end) = key::all(&prefix);
        let (start, end): (Bound<&[u8]>, Bound<&[u8]>) =
            (start.as_ref().map(|v| &**v), end.as_ref().map(|v| &**v));
        let mut rows = Rows::new(self)?;
        let mut chunk = Chunk::new();
        loop {
            match at {
                At::View(view) => txn.scan(view, start, end, &mut chunk).await?,
                At::Latest => txn.scan_latest(start, end, &mut chunk).await?,
            }
            for i in 0..chunk.len() {
                rows.push(chunk.row(i).1)?;
            }
            if !chunk.more() {
                break;
            }
        }
        rows.finish();
        Ok(rows)
    }
}

/// Decoded rows of one table.
pub(crate) struct Rows {
    decoder: Decoder,
    columns: Vec<Column>,
}

impl Rows {
    fn new(table: &System) -> Result<Self, Error> {
        let fields = table.fields();
        let columns: Result<Vec<_>, _> = fields
            .iter()
            .map(|f| Column::with_capacity(f.ty, 0))
            .collect();
        Ok(Rows {
            decoder: Decoder::new(&fields, &vec![true; fields.len()])?,
            columns: columns?,
        })
    }

    fn push(&mut self, value: &[u8]) -> Result<(), Error> {
        Ok(self.decoder.row(value, &mut self.columns)?)
    }

    fn finish(&mut self) {
        self.decoder.finish(&mut self.columns);
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = Vec<Datum>> + '_ {
        let len = self.columns.first().map_or(0, Column::len);
        (0..len).map(|i| self.columns.iter().map(|c| c.datum(i)).collect())
    }
}

/// `XX001`: a catalog row that no version of this code wrote.
pub(crate) fn corrupt() -> Error {
    ExecError::new(SqlState::DataCorrupted, "corrupt catalog row").into()
}

/// A group's or a database's number as a column value.
pub(crate) fn number(n: u64) -> Result<Datum, Error> {
    i64::try_from(n).map(Datum::Int8).map_err(|_| corrupt())
}

/// An id's column value.
pub(crate) fn id_datum(id: u32) -> Datum {
    Datum::Int8(i64::from(id))
}

/// A string's column value.
pub(crate) fn text(s: &str) -> Datum {
    Datum::Text(s.into())
}

/// Ordinals as a column stores them.
pub(crate) fn ordinals(columns: &[usize]) -> Datum {
    let all: Vec<String> = columns.iter().map(usize::to_string).collect();
    text(&all.join(","))
}

/// Reads a row's columns one after another.
pub(crate) struct Cursor(std::vec::IntoIter<Datum>);

impl Cursor {
    pub(crate) fn new(row: Vec<Datum>) -> Self {
        Cursor(row.into_iter())
    }

    pub(crate) fn id_or_null(&mut self) -> Result<Option<u32>, Error> {
        match self.0.next() {
            Some(Datum::Int8(v)) => u32::try_from(v).map(Some).map_err(|_| corrupt()),
            Some(Datum::Null) => Ok(None),
            _ => Err(corrupt()),
        }
    }

    pub(crate) fn id(&mut self) -> Result<u32, Error> {
        self.id_or_null()?.ok_or_else(corrupt)
    }

    pub(crate) fn long(&mut self) -> Result<u64, Error> {
        match self.0.next() {
            Some(Datum::Int8(v)) => u64::try_from(v).map_err(|_| corrupt()),
            _ => Err(corrupt()),
        }
    }

    pub(crate) fn signed(&mut self) -> Result<i64, Error> {
        match self.0.next() {
            Some(Datum::Int8(v)) => Ok(v),
            _ => Err(corrupt()),
        }
    }

    pub(crate) fn int(&mut self) -> Result<i32, Error> {
        match self.0.next() {
            Some(Datum::Int4(v)) => Ok(v),
            _ => Err(corrupt()),
        }
    }

    pub(crate) fn flag(&mut self) -> Result<bool, Error> {
        match self.0.next() {
            Some(Datum::Bool(v)) => Ok(v),
            _ => Err(corrupt()),
        }
    }

    pub(crate) fn text_or_null(&mut self) -> Result<Option<String>, Error> {
        match self.0.next() {
            Some(Datum::Text(s)) => Ok(Some(s.into())),
            Some(Datum::Null) => Ok(None),
            _ => Err(corrupt()),
        }
    }

    pub(crate) fn bytes_or_null(&mut self) -> Result<Option<Box<[u8]>>, Error> {
        match self.0.next() {
            Some(Datum::Bytea(v)) => Ok(Some(v)),
            Some(Datum::Null) => Ok(None),
            _ => Err(corrupt()),
        }
    }

    pub(crate) fn text(&mut self) -> Result<String, Error> {
        self.text_or_null()?.ok_or_else(corrupt)
    }

    /// Ordinals, each below `width`.
    pub(crate) fn ordinals(&mut self, width: usize) -> Result<Vec<usize>, Error> {
        let all = self.text()?;
        let some = all.split(',').filter(|_| !all.is_empty());
        some.map(|n| n.parse().ok().filter(|n| *n < width).ok_or_else(corrupt))
            .collect()
    }
}

#[cfg(test)]
mod tests;
