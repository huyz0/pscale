//! A row value written one column at a time, from what a client sent: a string goes from there
//! straight to its place.

use super::{corrupt, push_bytes};
use crate::batch::{Column, Values};
use crate::error::Result;
use crate::scalar::cast::{input, length_excess};
use crate::scalar::eval::Env;
use crate::scalar::text::parse_int;
use crate::types::{Datum, SqlType, TypeKind, packed};

/// A row value whose columns are given in their order; those left out are null.
#[derive(Debug, Default)]
pub struct Writer {
    bytes: Vec<u8>,
    columns: usize,
}

impl Writer {
    /// Begins a row of so many columns, over the last one.
    pub fn begin(&mut self, columns: usize) -> Result<()> {
        let n = u16::try_from(columns).map_err(|_| corrupt("more than 65,535 columns".into()))?;
        self.columns = columns;
        self.bytes.clear();
        self.bytes.extend_from_slice(&n.to_le_bytes());
        self.bytes.resize(2 + columns.div_ceil(8), 0xFF);
        // The bits past the last column are no column's.
        if let (Some(last), rest @ 1..) = (self.bytes.last_mut(), columns % 8) {
            *last = (1 << rest) - 1;
        }
        Ok(())
    }

    /// The row as [`super::encode`] would have it.
    #[inline]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Whether `column` has no value.
    #[inline]
    pub fn is_null(&self, column: usize) -> bool {
        self.bytes[2 + column / 8] >> (column % 8) & 1 == 1
    }

    /// Writes `d`, a value of its type, into `column`.
    #[inline]
    pub fn datum(&mut self, column: usize, d: &Datum) -> Result<()> {
        if d.is_null() {
            return Ok(());
        }
        match d.bytes() {
            Some(b) => push_bytes(&mut self.bytes, b)?,
            None => packed::pack(d, &mut self.bytes),
        }
        self.has(column);
        Ok(())
    }

    /// Writes row `at` of `from`, whose type's values lie as those of its own do, into `column`.
    #[inline]
    pub fn copy(&mut self, column: usize, from: &Column, at: usize) -> Result<()> {
        if !from.is_valid(at) {
            return Ok(());
        }
        match &from.values {
            Values::Bytes { .. } => push_bytes(&mut self.bytes, from.values.bytes(at))?,
            _ => from.pack(at, &mut self.bytes),
        }
        self.has(column);
        Ok(())
    }

    /// Writes what the input function of `ty` makes of `s` ([`input`]) into `column`.
    #[inline]
    pub fn input(&mut self, column: usize, s: &str, ty: SqlType, env: &Env<'_>) -> Result<()> {
        match ty.kind {
            TypeKind::Text | TypeKind::Varchar | TypeKind::Bpchar => {}
            // The most common, without a value between.
            TypeKind::Int4 => {
                let v = parse_int(s, ty.kind)? as i32;
                self.bytes.extend_from_slice(&v.to_le_bytes());
                self.has(column);
                return Ok(());
            }
            TypeKind::Int8 => {
                let v = parse_int(s, ty.kind)?;
                self.bytes.extend_from_slice(&v.to_le_bytes());
                self.has(column);
                return Ok(());
            }
            _ => return self.datum(column, &input(s, ty, env)?),
        }
        let fits = length_excess(s.as_bytes(), ty)?.map_or(s, |cut| &s[..cut]);
        let start = self.bytes.len();
        push_bytes(&mut self.bytes, fits.as_bytes())?;
        if let (TypeKind::Bpchar, Some(n)) = (ty.kind, ty.max_chars()) {
            let n = usize::try_from(n).unwrap_or(0);
            let missing = n.saturating_sub(fits.chars().count());
            // A length has seven digits at most.
            let len = (fits.len() + missing) as u32;
            self.bytes[start..start + 4].copy_from_slice(&len.to_le_bytes());
            self.bytes.resize(start + 4 + fits.len() + missing, b' ');
        }
        self.has(column);
        Ok(())
    }

    #[inline]
    fn has(&mut self, column: usize) {
        debug_assert!(column < self.columns && self.is_null(column));
        self.bytes[2 + column / 8] &= !(1 << (column % 8));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::row::encode;
    use crate::types::Field;

    fn ty(kind: TypeKind, typmod: i32) -> SqlType {
        SqlType {
            typmod,
            ..SqlType::of(kind)
        }
    }

    #[test]
    fn a_row_written_by_column_is_the_encoded_row() {
        let env = Env::default();
        let of = [
            (ty(TypeKind::Int4, -1), "-7"),
            (ty(TypeKind::Int8, -1), " 0x10 "),
            (ty(TypeKind::Int2, -1), "12"),
            (ty(TypeKind::Text, -1), "a string"),
            (ty(TypeKind::Varchar, 7), "abc   "),
            (ty(TypeKind::Bpchar, 9), "é"),
            (ty(TypeKind::Bpchar, 9), "éa345   "),
            (ty(TypeKind::Bpchar, -1), "ab "),
            (ty(TypeKind::Numeric, -1), "1.50"),
            (ty(TypeKind::Bytea, -1), "\\x0102"),
            (ty(TypeKind::Bool, -1), "t"),
            (ty(TypeKind::Text, -1), ""),
        ];
        // Each count of columns, each second one of them left out or none.
        for n in 0..=of.len() {
            for skip in [1, 2, 3] {
                let of = &of[..n];
                let schema: Vec<Field> =
                    of.iter().map(|(t, _)| Field::new("c", *t, true)).collect();
                let mut writer = Writer::default();
                writer.begin(3).unwrap();
                writer.begin(n).unwrap();
                let mut row = vec![Datum::Null; n];
                for i in (0..n).step_by(skip) {
                    let (ty, s) = of[i];
                    row[i] = input(s, ty, &env).unwrap();
                    writer.input(i, s, ty, &env).unwrap();
                }
                let mut expected = Vec::new();
                encode(&row, &schema, &mut expected).unwrap();
                assert_eq!(writer.bytes(), expected, "{n} columns, every {skip}");
                for (i, d) in row.iter().enumerate() {
                    assert_eq!(writer.is_null(i), d.is_null());
                }
            }
        }
    }

    #[test]
    fn a_row_written_from_columns_is_the_encoded_row() {
        let env = Env::default();
        // One of each way that a batch has values, with a null behind each.
        let of = [
            (TypeKind::Bool, "t"),
            (TypeKind::Int2, "-12"),
            (TypeKind::Int4, "7"),
            (TypeKind::Date, "2024-02-29"),
            (TypeKind::Int8, "-8"),
            (TypeKind::Oid, "4000000000"),
            (TypeKind::Regclass, "42"),
            (TypeKind::Char, "x"),
            (TypeKind::Money, "$1.25"),
            (TypeKind::Time, "01:02:03.4"),
            (TypeKind::TimestampTz, "2024-02-29 01:02:03+04"),
            (TypeKind::TimeTz, "01:02:03+04"),
            (TypeKind::Float4, "1.5"),
            (TypeKind::Float8, "-0"),
            (TypeKind::Uuid, "00112233-4455-6677-8899-aabbccddeeff"),
            (TypeKind::Interval, "1 mon 2 days 3 s"),
            (TypeKind::Numeric, "1.50"),
            (TypeKind::Text, "a string"),
            (TypeKind::Bytea, "\\x0102"),
            (TypeKind::Jsonb, "[1, {\"a\": null}]"),
            (TypeKind::Inet, "10.0.0.1/8"),
            (TypeKind::Varbit, "101"),
        ];
        let schema: Vec<Field> = of
            .iter()
            .map(|(k, _)| Field::new("c", SqlType::of(*k), true))
            .collect();
        let row = |null: usize| {
            let value = |(i, (k, s)): (usize, &(TypeKind, &str))| match i % 3 == null {
                true => Datum::Null,
                false => input(s, SqlType::of(*k), &env).unwrap(),
            };
            of.iter().enumerate().map(value).collect::<Vec<_>>()
        };
        let rows: Vec<Vec<Datum>> = (0..4).map(row).collect();
        let mut columns: Vec<Column> = { schema.iter() }
            .map(|f| Column::with_capacity(f.ty, 4).unwrap())
            .collect();
        for row in &rows {
            for (c, d) in columns.iter_mut().zip(row) {
                c.push(d).unwrap();
            }
        }
        let mut writer = Writer::default();
        for (at, row) in rows.iter().enumerate() {
            writer.begin(of.len()).unwrap();
            for (i, c) in columns.iter().enumerate() {
                writer.copy(i, c, at).unwrap();
            }
            let mut expected = Vec::new();
            encode(row, &schema, &mut expected).unwrap();
            assert_eq!(writer.bytes(), expected, "row {at}");
        }
    }

    #[test]
    fn a_string_too_long_and_a_row_too_wide_are_refused() {
        let env = Env::default();
        let mut writer = Writer::default();
        writer.begin(1).unwrap();
        for kind in [TypeKind::Varchar, TypeKind::Bpchar] {
            let e = writer.input(0, "abcd", ty(kind, 7), &env).unwrap_err();
            assert_eq!(e, input("abcd", ty(kind, 7), &env).unwrap_err());
            assert!(writer.is_null(0));
        }
        assert!(writer.begin(65_535).is_ok());
        assert!(writer.begin(65_536).is_err());
    }
}
