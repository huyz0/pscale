//! The benchmark table: 2,048 rows of (`int4`, `int8`, 16-byte `text`,
//! `bool`), each column NULL in one row of ten. `scripts/wire-baseline.sh`
//! builds the same rows in Postgres with [`TABLE_SQL`] so both sides encode
//! the same output.

use crate::rows::{Column, Values};

/// Rows in the table.
pub const ROWS: usize = 2048;

/// The same rows in Postgres.
pub const TABLE_SQL: &str = "CREATE TABLE t AS SELECT \
    CASE WHEN i % 10 = 0 THEN NULL ELSE i * 7919 - 8000000 END::int4 AS a, \
    CASE WHEN (i + 1) % 10 = 0 THEN NULL ELSE i::int8 * 1000000007 END AS b, \
    CASE WHEN (i + 2) % 10 = 0 THEN NULL ELSE 'row-' || lpad(i::text, 12, '0') END AS c, \
    CASE WHEN (i + 3) % 10 = 0 THEN NULL ELSE i % 3 = 0 END AS d \
    FROM generate_series(0, 2047) AS i";

/// The table's columns, owned.
pub struct Table {
    a: Vec<i32>,
    b: Vec<i64>,
    offsets: Vec<u32>,
    text: Vec<u8>,
    d: Vec<u8>,
    valid: [Vec<u8>; 4],
}

impl Default for Table {
    fn default() -> Self {
        let mut t = Table {
            a: Vec::with_capacity(ROWS),
            b: Vec::with_capacity(ROWS),
            offsets: vec![0],
            text: Vec::with_capacity(ROWS * 16),
            d: vec![0; ROWS / 8],
            valid: std::array::from_fn(|_| vec![0; ROWS / 8]),
        };
        for i in 0..ROWS {
            t.a.push((i as i32) * 7919 - 8_000_000);
            t.b.push(i as i64 * 1_000_000_007);
            t.text.extend_from_slice(format!("row-{i:012}").as_bytes());
            t.offsets.push(t.text.len() as u32);
            if i % 3 == 0 {
                t.d[i / 8] |= 1 << (i % 8);
            }
            for (c, v) in t.valid.iter_mut().enumerate() {
                if (i + c) % 10 != 0 {
                    v[i / 8] |= 1 << (i % 8);
                }
            }
        }
        t
    }
}

impl Table {
    /// The four columns, borrowing the table.
    pub fn columns(&self) -> [Column<'_>; 4] {
        [
            Column {
                values: Values::Int32(&self.a),
                validity: Some(&self.valid[0]),
            },
            Column {
                values: Values::Int64(&self.b),
                validity: Some(&self.valid[1]),
            },
            Column {
                values: Values::Text {
                    offsets: &self.offsets,
                    data: &self.text,
                },
                validity: Some(&self.valid[2]),
            },
            Column {
                values: Values::Bool(&self.d),
                validity: Some(&self.valid[3]),
            },
        ]
    }
}
