//! Where several columns of a table's rows are, told without the table.

use super::{Lacked, Reader, Short};
use crate::error::Result;
use crate::types::TypeKind;
use crate::types::packed;

/// The way to some of a table's columns, of any type, in one pass over a row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Places {
    /// How wide each column up to the last of them is, and 0 for one that has a length before it.
    widths: Box<[u8]>,
    /// In the order asked for.
    wanted: Box<[Wanted]>,
    /// The numbers of `wanted` in the order of a row.
    order: Box<[u8]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Wanted {
    column: u16,
    /// What rows have there that were stored before the column was added, if not null.
    lacked: Option<Box<[u8]>>,
}

impl Places {
    /// The way to the columns `wanted`, at most 255, of a table with columns of `kinds`; `short` tells what
    /// rows that lack one have in it. None if there is no such column.
    pub fn new(
        kinds: impl IntoIterator<Item = TypeKind>,
        wanted: &[usize],
        short: Option<&Short>,
    ) -> Option<Places> {
        // No fixed width is above 18.
        let width = |kind| packed::width(kind).unwrap_or(0) as u8;
        let len = wanted.iter().max().map_or(0, |last| last + 1);
        let widths: Box<[u8]> = kinds.into_iter().take(len).map(width).collect();
        let one = |&at: &usize| {
            let lacked = match short.and_then(|s| s.stored(at)) {
                Some(Lacked::Value(v)) if *widths.get(at)? == 0 => v.get(4..),
                Some(Lacked::Value(v)) => Some(&v[..]),
                _ => None,
            };
            Some(Wanted {
                column: at.try_into().ok()?,
                lacked: lacked.map(Into::into),
            })
        };
        let wanted = wanted.iter().map(one).collect::<Option<_>>()?;
        Places::of_parts(widths, wanted)
    }

    fn of_parts(widths: Box<[u8]>, wanted: Box<[Wanted]>) -> Option<Places> {
        let mut order: Box<[u8]> = (0..u8::try_from(wanted.len()).ok()?).collect();
        order.sort_by_key(|n| wanted[usize::from(*n)].column);
        let known = |w: &Wanted| usize::from(w.column) < widths.len();
        wanted.iter().all(known).then_some(Places {
            widths,
            wanted,
            order,
        })
    }

    /// How many columns are asked for.
    pub fn count(&self) -> usize {
        self.wanted.len()
    }

    /// The bytes of what rows have that lack a column.
    pub fn lacked(&self) -> usize {
        let lacked = self.wanted.iter().flat_map(|w| &w.lacked);
        lacked.map(|l| l.len()).sum()
    }

    /// Puts the bytes that the row value `row` has in each of the columns, or those that a row has which
    /// lacks it, into `out`, and none for null. That they are a value of its kind is not looked at.
    pub fn find<'a>(&'a self, row: &'a [u8], out: &mut Vec<Option<&'a [u8]>>) -> Result<()> {
        out.clear();
        out.extend(self.wanted.iter().map(|w| w.lacked.as_deref()));
        let mut r = Reader { rest: row };
        let n = usize::from(u16::from_le_bytes(r.array()?));
        let nulls = r.take(n.div_ceil(8))?;
        let mut order = self.order.iter().map(|n| usize::from(*n)).peekable();
        for (at, width) in self.widths.iter().enumerate().take(n) {
            let value = match (nulls[at / 8] >> (at % 8) & 1, usize::from(*width)) {
                (1, _) => None,
                (_, 0) => {
                    let len = r.len()?;
                    Some(r.take(len)?)
                }
                (_, w) => Some(r.take(w)?),
            };
            let here = |n: &usize| usize::from(self.wanted[*n].column) == at;
            while let Some(n) = order.next_if(here) {
                out[n] = value;
            }
        }
        Ok(())
    }

    /// Appends it as bytes, for [`Places::read`].
    pub fn write(&self, out: &mut Vec<u8>) {
        // Neither is above what a table can have.
        out.extend_from_slice(&(self.widths.len() as u16).to_le_bytes());
        out.extend_from_slice(&self.widths);
        out.push(self.wanted.len() as u8);
        for w in &self.wanted {
            out.extend_from_slice(&w.column.to_le_bytes());
            out.push(w.lacked.is_some().into());
            if let Some(lacked) = &w.lacked {
                out.extend_from_slice(&(lacked.len() as u32).to_le_bytes());
                out.extend_from_slice(lacked);
            }
        }
    }

    /// Reads what [`Places::write`] appended, off the start of `bytes`.
    pub fn read(bytes: &mut &[u8]) -> Option<Places> {
        let mut r = Reader { rest: bytes };
        let widths = u16::from_le_bytes(r.array().ok()?);
        let widths = r.take(widths.into()).ok()?.into();
        let [count] = r.array().ok()?;
        let mut one = || {
            let column = u16::from_le_bytes(r.array().ok()?);
            let lacked = match r.array().ok()? {
                [0] => None,
                _ => {
                    let len = r.len().ok()?;
                    Some(r.take(len).ok()?.into())
                }
            };
            Some(Wanted { column, lacked })
        };
        let wanted = (0..count).map(|_| one()).collect::<Option<_>>()?;
        *bytes = r.rest;
        Places::of_parts(widths, wanted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::row::encode;
    use crate::types::{Datum, Field, SqlType};

    fn schema() -> Vec<Field> {
        let kinds = [
            TypeKind::Text,
            TypeKind::Int4,
            TypeKind::Numeric,
            TypeKind::Text,
            TypeKind::Uuid,
        ];
        let field = |k: TypeKind| Field::new("c", SqlType::of(k), true);
        kinds.map(field).into()
    }

    fn kinds() -> impl Iterator<Item = TypeKind> {
        schema().into_iter().map(|f| f.ty.kind)
    }

    fn row(values: [Datum; 3]) -> Vec<u8> {
        let mut out = Vec::new();
        encode(&values, &schema()[..3], &mut out).unwrap();
        out
    }

    fn found<'a>(places: &'a Places, row: &'a [u8]) -> Vec<Option<&'a [u8]>> {
        let mut out = vec![Some(&b"of the row before"[..])];
        places.find(row, &mut out).unwrap();
        out
    }

    #[test]
    fn columns_are_found_in_the_order_asked_for() {
        let row = row([Datum::Text("one".into()), Datum::Int4(258), Datum::Null]);
        let places = Places::new(kinds(), &[1, 0, 2, 1], None).unwrap();
        let four = Some(&[2, 1, 0, 0][..]);
        assert_eq!(found(&places, &row), [four, Some(b"one"), None, four]);
        assert_eq!(places.count(), 4);
        // It ends before a column that none asks for.
        let places = Places::new(kinds(), &[0], None).unwrap();
        assert_eq!(found(&places, &row[..10]), [Some(&b"one"[..])]);
        assert!(places.find(&row[..9], &mut Vec::new()).is_err());
        assert_eq!(Places::new(kinds(), &[5], None), None);
        let none = Places::new(kinds(), &[], None).unwrap();
        assert_eq!(found(&none, &row), []);
    }

    #[test]
    fn a_row_stored_before_a_column_has_what_the_column_began_with() {
        let mut empty = 0u32.to_le_bytes().to_vec();
        let lacked = vec![
            Lacked::Value(empty.clone().into()),
            Lacked::Value([7; 16].into()),
        ];
        let short = Short::new(3, lacked).unwrap();
        let of = |short| Places::new(kinds(), &[4, 3, 1], short).unwrap();
        let places = of(Some(&short));
        assert_eq!((places.lacked(), of(None).lacked()), (16, 0));
        let old = row([Datum::Null, Datum::Null, Datum::Null]);
        assert_eq!(
            found(&places, &old),
            [Some(&[7; 16][..]), Some(&[][..]), None]
        );
        assert_eq!(found(&of(None), &old), [None; 3]);
        // One that has the column, though null, does not lack it.
        let mut new = Vec::new();
        encode(
            &[
                Datum::Null,
                Datum::Null,
                Datum::Null,
                Datum::Null,
                Datum::Null,
            ],
            &schema(),
            &mut new,
        )
        .unwrap();
        assert_eq!(found(&places, &new), [None; 3]);

        let mut bytes = Vec::new();
        places.write(&mut bytes);
        for cut in 0..bytes.len() {
            assert_eq!(Places::read(&mut &bytes[..cut]), None);
        }
        bytes.append(&mut empty);
        let mut rest = &bytes[..];
        assert_eq!(Places::read(&mut rest), Some(places));
        assert_eq!(rest, [0; 4]);
    }
}
