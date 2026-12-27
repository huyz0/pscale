//! Rows from before their table was given more columns.

use super::corrupt;
use crate::error::{ExecError, Result, SqlState};

/// What a row reads as in a column that it lacks.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Lacked {
    /// This value, as rows have it.
    Value(Box<[u8]>),
    /// Null.
    Null,
    /// Every row was given a value when the column was added: one without it was read as it was
    /// before.
    None,
}

impl Lacked {
    /// The value of `row`, the encoding of one column.
    pub fn of(row: &[u8]) -> Result<Lacked> {
        match row {
            [1, 0, 0, value @ ..] => Ok(Lacked::Value(value.into())),
            [1, 0, 1] => Ok(Lacked::Null),
            _ => Err(corrupt("another row than one of one column".into())),
        }
    }
}

/// What the rows of a table read as that were written before its last columns were added: they
/// have fewer values than the table has columns, and those they lack are the same for all of them.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Short {
    /// The columns of the table.
    width: u16,
    /// The first that a row may lack.
    first: u16,
    /// Of each column from there on.
    lacked: Vec<Lacked>,
}

impl Short {
    /// For a table whose rows have the first `kept` columns at least, and may lack those of `lacked`,
    /// which are all the others.
    pub fn new(kept: usize, lacked: Vec<Lacked>) -> Result<Short> {
        let number =
            |n: usize| u16::try_from(n).map_err(|_| corrupt("more than 65,535 columns".into()));
        if kept == 0 || lacked.is_empty() {
            return Err(corrupt("a table all of whose columns were added".into()));
        }
        Ok(Short {
            width: number(kept + lacked.len())?,
            first: number(kept)?,
            lacked,
        })
    }

    /// What [`Short::new`] made it of.
    pub(crate) fn parts(&self) -> (usize, &[Lacked]) {
        (self.first.into(), &self.lacked)
    }

    /// `row` with all its columns.
    pub fn whole(&self, row: Vec<u8>) -> Result<Vec<u8>> {
        if !self.is_short(&row) {
            return Ok(row);
        }
        let mut out = Vec::with_capacity(row.len() + self.growth());
        self.complete(&row, &mut out)?;
        Ok(out)
    }

    /// The same for who gives every row the values that none may lack: they read as null.
    pub fn filling(&self) -> Short {
        let mut out = self.clone();
        for l in &mut out.lacked {
            if *l == Lacked::None {
                *l = Lacked::Null;
            }
        }
        out
    }

    /// What a row that lacks column `at`, which has a length, has in it: none if null, or if no row
    /// that anybody may see lacks it.
    pub fn lacked(&self, at: usize) -> Result<Option<&[u8]>> {
        let lacked = at.checked_sub(usize::from(self.first));
        let Some(Lacked::Value(v)) = lacked.and_then(|n| self.lacked.get(n)) else {
            return Ok(None);
        };
        let mut r = super::Reader { rest: v };
        let len = r.len()?;
        r.take(len).map(Some)
    }

    /// What a row that lacks column `at` has in it, as it would be stored; none if no row lacks it.
    pub(super) fn stored(&self, at: usize) -> Option<&Lacked> {
        self.lacked.get(at.checked_sub(self.first.into())?)
    }

    /// Whether a row may lack column `at`.
    pub fn may_lack(&self, at: usize) -> bool {
        at >= usize::from(self.first)
    }

    /// The most bytes that a row can grow by.
    pub fn growth(&self) -> usize {
        let values = self.lacked.iter().map(|l| match l {
            Lacked::Value(v) => v.len(),
            _ => 0,
        });
        values.sum::<usize>() + self.lacked.len().div_ceil(8)
    }

    /// Whether `row` lacks columns.
    #[inline]
    pub fn is_short(&self, row: &[u8]) -> bool {
        row.first_chunk()
            .is_some_and(|c| u16::from_le_bytes(*c) < self.width)
    }

    /// Appends `row` to `out` with the values it lacks, if [`Short::is_short`]; what else is wrong
    /// with it is left to who reads it.
    pub fn complete(&self, row: &[u8], out: &mut Vec<u8>) -> Result<()> {
        let have = row.first_chunk().map_or(0, |c| u16::from_le_bytes(*c));
        if have < self.first {
            return Err(corrupt(format!(
                "{have} columns where the table has {}",
                self.width
            )));
        }
        let (have, width) = (usize::from(have), usize::from(self.width));
        let nulls = (row.get(2..2 + have.div_ceil(8))).ok_or_else(super::truncated)?;
        out.extend_from_slice(&self.width.to_le_bytes());
        let start = out.len();
        out.extend_from_slice(nulls);
        out.resize(start + width.div_ceil(8), 0);
        let lacks = &self.lacked[have - usize::from(self.first)..];
        out.extend_from_slice(&row[2 + nulls.len()..]);
        for (i, lacked) in lacks.iter().enumerate() {
            match lacked {
                Lacked::Value(v) => out.extend_from_slice(v),
                Lacked::Null => out[start + (have + i) / 8] |= 1 << ((have + i) % 8),
                Lacked::None => {
                    let e = "could not serialize access due to concurrent update";
                    return Err(ExecError::new(SqlState::Source("40001"), e));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::encode;
    use super::*;
    use crate::types::{Datum, Field, SqlType, TypeKind};

    /// The short rows of a table of `fields` whose columns after the first `kept` were added with
    /// `values`.
    fn short(fields: &[Field], kept: usize, values: &[Datum]) -> Short {
        let one = |(f, v): (&Field, &Datum)| {
            let mut row = Vec::new();
            encode(std::slice::from_ref(v), std::slice::from_ref(f), &mut row).unwrap();
            Lacked::of(&row).unwrap()
        };
        Short::new(kept, fields[kept..].iter().zip(values).map(one).collect()).unwrap()
    }

    /// Every number of columns a row may have, each with and without nulls, is the row that has them
    /// all.
    #[test]
    fn a_short_row_is_completed_to_the_one_that_has_all() {
        let field = |kind| Field::new("c", SqlType::of(kind), true);
        let (mut fields, mut values) = (Vec::new(), Vec::new());
        for i in 0..20 {
            let (f, v) = match i % 3 {
                0 => (TypeKind::Int4, Datum::Int4(i)),
                1 => (TypeKind::Text, Datum::Text("some text".into())),
                _ => (TypeKind::Bool, Datum::Bool(true)),
            };
            fields.push(field(f));
            values.push(if i % 5 == 4 { Datum::Null } else { v });
        }
        for kept in 1..20 {
            let short = short(&fields, kept, &values[kept..]);
            for have in kept..=20 {
                for null in 0..have {
                    let mut row = values.clone();
                    row[null] = Datum::Null;
                    let (mut some, mut all) = (Vec::new(), Vec::new());
                    encode(&row[..have], &fields[..have], &mut some).unwrap();
                    encode(&row, &fields, &mut all).unwrap();
                    assert_eq!(short.is_short(&some), have < 20);
                    let mut out = vec![7];
                    short.complete(&some, &mut out).unwrap();
                    assert_eq!(out[1..], all, "{kept} {have} {null}");
                    assert!(all.len() <= some.len() + short.growth());
                }
            }
        }
    }

    /// A row from before a column whose every row was written belongs to an older version of the
    /// table than the reader has.
    #[test]
    fn a_row_that_no_version_of_now_has_is_refused() {
        let value = Lacked::Value(Box::new([1]));
        let short = Short::new(1, vec![value, Lacked::None, Lacked::Null]).unwrap();
        let read = |row: &[u8]| short.whole(row.to_vec());
        for row in [&[1, 0, 1][..], &[2, 0, 3]] {
            assert_eq!(read(row).unwrap_err().state.code(), "40001");
        }
        assert_eq!(read(&[3, 0, 7]).unwrap(), [4, 0, 15]);
        let mut out = Vec::new();
        short.filling().complete(&[1, 0, 1], &mut out).unwrap();
        assert_eq!(out, [4, 0, 13, 1]);
    }

    #[test]
    fn one_that_lacks_other_columns_is_corrupt() {
        let two = Short::new(2, vec![Lacked::Null]).unwrap();
        for row in [&[1, 0, 1][..], &[2], &[2, 0], &[]] {
            let e = two.complete(row, &mut Vec::new()).unwrap_err();
            assert_eq!(e.state.code(), "XX001", "{row:?}");
        }
        assert!(!two.may_lack(1) && two.may_lack(2));
        for (kept, lacked) in [(0, 1), (1, 0), (1, 65_535)] {
            assert!(
                Short::new(kept, vec![Lacked::Null; lacked]).is_err(),
                "{kept}"
            );
        }
        for row in [&[][..], &[1, 0], &[2, 0, 0, 1], &[1, 0, 1, 1]] {
            assert!(Lacked::of(row).is_err(), "{row:?}");
        }
    }
}
