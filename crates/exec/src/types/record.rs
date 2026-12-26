//! Rows as values (`record`): the fields that `ROW(..)` or a whole row of a table has.
//!
//! What describes a record stands behind its fields, and is the same in all that one expression
//! makes, a [`Shape`]:
//!
//! - the fields, each packed as in an array, a null as nothing;
//! - where each ends (`u32`);
//! - a bitmap of those that are null;
//! - the shape: the OID of each field's type (`u32`), where each name ends (`u32`), the names, how
//!   long they are (`u32`) and how many fields there are (`u16`).
//!
//! The names are there for JSON; two records are compared by their fields alone.

use std::cmp::Ordering;
use std::sync::Arc;

use super::packed::{le, unpack, with_cmp};
use super::{Datum, TypeKind};

/// The names and types of a record's fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shape(Arc<[u8]>);

/// The most fields of a record (`MaxTupleAttributeNumber`).
pub const MAX_FIELDS: usize = 1664;

/// How long the names are, and how many.
const TAIL: usize = 6;

impl Shape {
    /// The shape of these fields, of which there are at most [`MAX_FIELDS`].
    pub fn new<'n>(fields: impl Iterator<Item = (&'n str, TypeKind)>) -> Shape {
        let (mut oids, mut ends) = (Vec::new(), Vec::new());
        let (mut names, mut len) = (String::new(), 0u16);
        for (name, kind) in fields {
            oids.extend_from_slice(&kind.oid().to_le_bytes());
            names.push_str(name);
            ends.extend_from_slice(&(names.len() as u32).to_le_bytes());
            len += 1;
        }
        let mut tail = oids;
        tail.extend(ends);
        tail.extend_from_slice(names.as_bytes());
        tail.extend_from_slice(&(names.len() as u32).to_le_bytes());
        tail.extend_from_slice(&len.to_le_bytes());
        Shape(tail.into())
    }

    /// How many fields it has.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        let [.., a, b] = self.0[..] else {
            return 0;
        };
        u16::from_le_bytes([a, b]).into()
    }

    /// The kind of each field.
    pub fn kinds(&self) -> impl Iterator<Item = TypeKind> {
        let oids = self.0[..4 * self.len()].chunks_exact(4);
        oids.filter_map(|b| TypeKind::of_oid(u32::from_le_bytes(le(b))))
    }

    /// Has `put` write the record of `fields`, as many as it has.
    pub(crate) fn write<E>(
        &self,
        fields: &[Option<&[u8]>],
        mut put: impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        fields.iter().flatten().try_for_each(|b| put(b))?;
        let mut end = 0;
        for f in fields {
            end += f.map_or(0, <[u8]>::len) as u32;
            put(&end.to_le_bytes())?;
        }
        for eight in fields.chunks(8) {
            let bits = eight.iter().enumerate();
            put(&[bits.fold(0, |b, (i, f)| b | u8::from(f.is_none()) << i)])?;
        }
        put(&self.0)
    }
}

/// A record's parts, borrowed from its bytes.
#[derive(Clone, Copy, Debug)]
pub struct RecordRef<'a> {
    len: usize,
    data: &'a [u8],
    ends: &'a [u8],
    nulls: &'a [u8],
    oids: &'a [u8],
    name_ends: &'a [u8],
    names: &'a [u8],
}

fn number(b: &[u8], i: usize) -> usize {
    u32::from_le_bytes(le(&b[4 * i..])) as usize
}

/// Part `i` of `data`, whose parts end at `ends`.
fn part<'a>(data: &'a [u8], ends: &[u8], i: usize) -> &'a [u8] {
    let from = if i == 0 { 0 } else { number(ends, i - 1) };
    &data[from..number(ends, i)]
}

impl<'a> RecordRef<'a> {
    /// The record that `b` holds; `None` if its lengths do not add up.
    pub fn new(b: &'a [u8]) -> Option<RecordRef<'a>> {
        let (rest, tail) = b.split_last_chunk::<TAIL>()?;
        let len = usize::from(u16::from_le_bytes([tail[4], tail[5]]));
        let mut rest = rest;
        let mut last = |n: usize| {
            let (before, part) = rest.split_at_checked(rest.len().checked_sub(n)?)?;
            rest = before;
            Some(part)
        };
        let names = last(number(tail, 0))?;
        let name_ends = last(4 * len)?;
        let oids = last(4 * len)?;
        let nulls = last(len.div_ceil(8))?;
        let ends = last(4 * len)?;
        let all = |ends: &[u8]| len.checked_sub(1).map_or(0, |i| number(ends, i));
        (all(ends) == rest.len() && all(name_ends) == names.len()).then_some(RecordRef {
            len,
            data: rest,
            ends,
            nulls,
            oids,
            name_ends,
            names,
        })
    }

    /// The record of a value made by this crate.
    pub fn of(b: &'a [u8]) -> RecordRef<'a> {
        RecordRef::new(b).expect("a whole record")
    }

    /// How many fields it has.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.len
    }

    /// About how long it is as text.
    pub(crate) fn text_len(&self) -> usize {
        2 * self.data.len() + 8 * self.len
    }

    /// The type of field `i`.
    pub fn kind(&self, i: usize) -> TypeKind {
        TypeKind::of_oid(number(self.oids, i) as u32).unwrap_or(TypeKind::Text)
    }

    /// The name of field `i`.
    pub fn name(&self, i: usize) -> &'a [u8] {
        part(self.names, self.name_ends, i)
    }

    /// Field `i`, packed; `None` for null.
    pub fn item(&self, i: usize) -> Option<&'a [u8]> {
        let null = self.nulls[i / 8] >> (i % 8) & 1 == 1;
        (!null).then(|| part(self.data, self.ends, i))
    }

    /// Field `i` as a value.
    pub fn datum(&self, i: usize) -> Datum {
        let b = self.item(i);
        b.map_or(Datum::Null, |b| unpack(self.kind(i), b))
    }

    /// Every field's kind and value.
    pub fn items(self) -> impl Iterator<Item = (TypeKind, Option<&'a [u8]>)> {
        (0..self.len).map(move |i| (self.kind(i), self.item(i)))
    }
}

/// `record_cmp`: the fields in turn, a null above every value, then how many there are. The binder
/// has seen to it that their types are the same. A null's place in a column holds no bytes, and what
/// is said of it is not looked at.
pub(crate) fn compare(a: &[u8], b: &[u8]) -> Ordering {
    if a.is_empty() || b.is_empty() {
        return Ordering::Equal;
    }
    let (x, y) = (RecordRef::of(a), RecordRef::of(b));
    let fields = x
        .items()
        .zip(y.items())
        .map(|((k, a), (l, b))| match (a, b) {
            _ if k != l => k.oid().cmp(&l.oid()),
            (Some(a), Some(b)) if k.is_array() => super::array::compare(a, b),
            (Some(a), Some(b)) => with_cmp!(k, |cmp| cmp(a, b)),
            _ => a.is_none().cmp(&b.is_none()),
        });
    let mut unlike = fields.filter(|o| o.is_ne());
    unlike.next().unwrap_or(x.len.cmp(&y.len))
}

#[cfg(test)]
mod tests {
    use super::*;
    use TypeKind::{Float8, Int4, Text};

    fn record(fields: &[(&str, TypeKind, Option<&[u8]>)]) -> Vec<u8> {
        let shape = Shape::new(fields.iter().map(|f| (f.0, f.1)));
        assert_eq!(shape.len(), fields.len());
        assert!(shape.kinds().eq(fields.iter().map(|f| f.1)));
        let values: Vec<_> = fields.iter().map(|f| f.2).collect();
        let mut out = Vec::new();
        let done: Result<(), ()> = shape.write(&values, |b| {
            out.extend_from_slice(b);
            Ok(())
        });
        done.unwrap();
        out
    }

    #[test]
    fn a_records_fields_are_read_as_they_were_written() {
        let one = 1i32.to_le_bytes();
        let mut fields = vec![
            ("a", Int4, Some(&one[..])),
            ("", Text, Some(b"")),
            ("né", Text, None),
        ];
        fields.extend((0..7).map(|_| ("x", Text, Some(&b"yz"[..]))));
        fields.push(("last", Float8, None));
        for n in 0..=fields.len() {
            let b = record(&fields[..n]);
            let r = RecordRef::of(&b);
            assert_eq!(r.len(), n);
            for (i, f) in fields[..n].iter().enumerate() {
                let read = (r.name(i), r.kind(i), r.item(i));
                assert_eq!(read, (f.0.as_bytes(), f.1, f.2));
            }
            for cut in 0..b.len() {
                assert!(cut + 1 != b.len() || RecordRef::new(&b[..cut]).is_none());
            }
        }
        assert!(RecordRef::new(&[]).is_none());
    }

    #[test]
    fn records_are_compared_field_by_field() {
        let float = |x: f64| x.to_le_bytes();
        let (zero, minus, two) = (float(0.0), float(-0.0), float(2.0));
        let pair =
            |x: Option<&[u8]>, y: Option<&[u8]>, name| record(&[(name, Float8, x), ("t", Text, y)]);
        // In order; those of one line are equal.
        let lines = [
            vec![
                pair(Some(&zero), Some(b"a"), "x"),
                pair(Some(&minus), Some(b"a"), "y"),
            ],
            vec![pair(Some(&zero), Some(b"b"), "x")],
            vec![pair(Some(&zero), None, "x")],
            vec![pair(Some(&two), Some(b"a"), "x")],
            vec![pair(None, Some(b"a"), "x")],
        ];
        for (i, a) in lines.iter().enumerate() {
            for (j, b) in lines.iter().enumerate() {
                for (a, b) in a.iter().flat_map(|a| b.iter().map(move |b| (a, b))) {
                    assert_eq!(compare(a, b), i.cmp(&j), "{i} {j}");
                }
            }
        }
        let short = record(&[("x", Float8, Some(&zero))]);
        assert_eq!(compare(&short, &lines[0][0]), Ordering::Less);
        let other = record(&[("x", Int4, Some(&[0; 4]))]);
        assert_eq!(compare(&other, &short), Int4.oid().cmp(&Float8.oid()));
    }
}
