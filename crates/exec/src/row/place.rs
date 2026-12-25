//! Where one column of a table's rows is, told without the table.

use super::Reader;
use crate::error::Result;
use crate::types::TypeKind;
use crate::types::packed;

/// The way to a column that has a length before it, such as a `vector`: how wide each column before it
/// is, a byte each, and 0 for one that has a length too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    before: Box<[u8]>,
    /// What rows have there that were stored before the column was added, if not null.
    lacked: Option<Box<[u8]>>,
}

impl Place {
    /// The column after those of the kinds `before`.
    pub fn after(before: impl IntoIterator<Item = TypeKind>) -> Place {
        // No fixed width is above 18.
        let width = |kind| packed::width(kind).unwrap_or(0) as u8;
        Place {
            before: before.into_iter().map(width).collect(),
            lacked: None,
        }
    }

    /// The same where rows that lack the column have `value` in it.
    pub fn lacking(self, value: Option<&[u8]>) -> Place {
        Place {
            lacked: value.map(Into::into),
            ..self
        }
    }

    /// What rows that lack the column have in it, if not null.
    pub fn lacked(&self) -> Option<&[u8]> {
        self.lacked.as_deref()
    }

    /// Reads what [`Place::bytes`] gave, for a column that rows lack only where it is null.
    pub fn of_bytes(bytes: &[u8]) -> Place {
        Place {
            before: bytes.into(),
            lacked: None,
        }
    }

    /// The way to the column as bytes, one for each before it.
    pub fn bytes(&self) -> &[u8] {
        &self.before
    }

    /// The bytes of the column in the row value `row`, or those that a row has which lacks it, unless
    /// it is null. That they are a value of its kind is not looked at.
    pub fn find<'a>(&'a self, row: &'a [u8]) -> Result<Option<&'a [u8]>> {
        let (mut r, column) = (Reader { rest: row }, self.before.len());
        let n = usize::from(u16::from_le_bytes(r.array()?));
        if n <= column {
            return Ok(self.lacked());
        }
        let nulls = r.take(n.div_ceil(8))?;
        let is_null = |i: usize| nulls[i / 8] >> (i % 8) & 1 == 1;
        if is_null(column) {
            return Ok(None);
        }
        for (i, width) in self.before.iter().enumerate() {
            if !is_null(i) {
                let len = match width {
                    0 => r.len()?,
                    w => usize::from(*w),
                };
                r.take(len)?;
            }
        }
        let len = r.len()?;
        r.take(len).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::row::encode;
    use crate::types::{Datum, Field, SqlType};

    fn field(kind: TypeKind) -> Field {
        Field::new("c", SqlType::of(kind), true)
    }

    #[test]
    fn a_column_is_found_past_every_other() {
        let of = |kind, value| (field(kind), value);
        let text = |s: &str| Datum::Text(s.into());
        let (fields, values): (Vec<_>, Vec<_>) = [
            of(TypeKind::Text, text("first")),
            of(TypeKind::Bool, Datum::Bool(true)),
            of(TypeKind::Int2, Datum::Int2(3)),
            of(TypeKind::Text, text("")),
            of(TypeKind::Int4, Datum::Int4(4)),
            of(TypeKind::Uuid, Datum::Uuid([7; 16])),
            of(TypeKind::Int8, Datum::Int8(5)),
            of(TypeKind::Text, text("ninth")),
            of(TypeKind::Text, text("last")),
        ]
        .into_iter()
        .unzip();
        // Every set of nulls.
        for nulls in 0u32..1 << values.len() {
            let is_null = |i: usize| nulls >> i & 1 == 1;
            let row: Vec<Datum> = (0..values.len())
                .map(|i| {
                    if is_null(i) {
                        Datum::Null
                    } else {
                        values[i].clone()
                    }
                })
                .collect();
            let mut bytes = Vec::new();
            encode(&row, &fields, &mut bytes).unwrap();
            for (column, value) in values.iter().enumerate() {
                let Datum::Text(value) = value else { continue };
                let place = Place::after(fields[..column].iter().map(|f| f.ty.kind));
                assert_eq!(place, Place::of_bytes(place.bytes()));
                let want = (!is_null(column)).then_some(value.as_bytes());
                assert_eq!(place.find(&bytes).unwrap(), want, "{nulls:b} {column}");
            }
        }
    }

    #[test]
    fn a_row_that_ends_early_is_corrupt() {
        let fields = [field(TypeKind::Int8), field(TypeKind::Text)];
        let mut row = Vec::new();
        encode(
            &[Datum::Int8(1), Datum::Text("word".into())],
            &fields,
            &mut row,
        )
        .unwrap();
        let place = Place::after([TypeKind::Int8]);
        assert_eq!(place.find(&row).unwrap(), Some(&b"word"[..]));
        for len in 0..row.len() {
            let e = place.find(&row[..len]).unwrap_err();
            assert_eq!(e.state.code(), "XX001", "{len}");
        }
        // One from before the column was added.
        let place = Place::after([TypeKind::Int8, TypeKind::Text]);
        assert_eq!(place.find(&row).unwrap(), None);
    }
}
