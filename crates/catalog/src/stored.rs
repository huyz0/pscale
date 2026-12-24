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
pub(crate) const FORMAT: i32 = 1;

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

    pub(crate) fn text(&mut self) -> Result<String, Error> {
        self.text_or_null()?.ok_or_else(corrupt)
    }

    /// Ordinals, each below `width`.
    pub(crate) fn ordinals(&mut self, width: usize) -> Result<Vec<usize>, Error> {
        self.text()?
            .split(',')
            .map(|n| n.parse().ok().filter(|n| *n < width).ok_or_else(corrupt))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes of format 1. If this test fails, databases on disk no longer open: raise
    /// `FORMAT`.
    #[test]
    fn the_stored_rows_keep_their_bytes() {
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let table = [
            id_datum(16_384),
            Datum::Bool(false),
            text("public"),
            text("t"),
            Datum::Int4(2),
            id_datum(16_385),
            text("t_pkey"),
            ordinals(&[1, 0]),
        ];
        let name = [
            text("public"),
            text("i"),
            id_datum(16_386),
            id_datum(16_384),
        ];
        let column = [
            id_datum(16_384),
            Datum::Int4(1),
            text("a"),
            id_datum(1700),
            Datum::Int4(-1),
            Datum::Bool(true),
            text("1 + 2"),
        ];
        let index = [
            id_datum(16_384),
            id_datum(16_386),
            text("i"),
            Datum::Bool(true),
            Datum::Bool(false),
            text("0"),
        ];
        let search = [
            id_datum(16_384),
            id_datum(16_387),
            text("s"),
            text("hnsw"),
            text("vector_l2_ops"),
            text("1"),
            text("m=8"),
        ];
        let check = [
            id_datum(16_384),
            id_datum(16_388),
            text("c"),
            text("a > 0"),
            Datum::Bool(true),
            Datum::Bool(false),
        ];
        let rows: Vec<String> = [
            (&RELATIONS, &name[..]),
            (&TABLES, &table),
            (&COLUMNS, &column),
            (&INDEXES, &index),
            (&VERSION, &[Datum::Int4(1), Datum::Int4(FORMAT)]),
            (&DATABASES, &[text("d"), id_datum(7)]),
            (&ANCHORS, &[id_datum(7), id_datum(3)]),
            (&PLACES, &[id_datum(16_384), id_datum(2)]),
            (&SEARCHES, &search),
            (&CHECKS, &check),
        ]
        .iter()
        .map(|(t, r)| {
            let (k, v) = (t.key(7, r).unwrap(), t.value(r).unwrap());
            format!("{} {}", hex(&k), hex(&v))
        })
        .collect();
        assert_eq!(
            rows,
            [
                "00000000000000070000000100000000017075626c696300016900 040000060000007075626\
                 c6963010000006902400000000000000040000000000000",
                "00000000000000070000000200000000018000000000004000 0800000040000000000000000\
                 60000007075626c6963010000007402000000014000000000000006000000745f706b6579030\
                 00000312c30",
                "000000000000000700000003000000000180000000000040000180000001 070000004000000\
                 0000000010000000100000061a406000000000000ffffffff010500000031202b2032",
                "00000000000000070000000400000000018000000000004000018000000000004002 0600000\
                 0400000000000000240000000000000010000006901000100000030",
                "000000000000000700000005000000000180000001 0200000100000001000000",
                "00000000000000070000000600000000016400 02000001000000640700000000000000",
                "00000000000000070000000700000000018000000000000007 0200000700000000000000\
                 0300000000000000",
                "00000000000000070000000800000000018000000000004000 0200000040000000000000020000\
                 0000000000",
                "00000000000000070000000900000000018000000000004000018000000000004003 0700000\
                 0400000000000000340000000000000010000007304000000686e73770d000000766563746f725f\
                 6c325f6f70730100000031030000006d3d38",
                "00000000000000070000000a00000000018000000000004000018000000000004004 0600000\
                 040000000000000044000000000000001000000630500000061203e20300100",
            ]
        );
    }
}
