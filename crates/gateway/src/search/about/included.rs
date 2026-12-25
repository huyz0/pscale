//! The columns of `INCLUDE`, as an index has them beside its words or vectors.

use pscale_exec::expr::BinaryOp;
use pscale_exec::plan::{Beside, TableRef, Test};
use pscale_exec::row::{self, Places};
use pscale_exec::types::{Datum, TypeKind};
use pscale_search::columns::{self, Condition, Kind, Value};

use super::{LONGEST, Unread};

/// How a column's stored bytes become what the index has. The numbers are in manifests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Form {
    /// As stored, to be read again.
    Kept,
    /// As stored, and equal values have equal bytes.
    Equal,
    Bool,
    Int2,
    Int4,
    Int8,
    /// Every bit of it can be told again, so there are two zeros and more than one that is no number.
    Float4,
    Float8,
}

impl Form {
    const ALL: [Form; 8] = [
        Form::Kept,
        Form::Equal,
        Form::Bool,
        Form::Int2,
        Form::Int4,
        Form::Int8,
        Form::Float4,
        Form::Float8,
    ];

    pub(crate) fn of(kind: TypeKind) -> Form {
        match kind {
            TypeKind::Bool => Form::Bool,
            TypeKind::Int2 => Form::Int2,
            TypeKind::Int4 | TypeKind::Date => Form::Int4,
            TypeKind::Int8 | TypeKind::Timestamp | TypeKind::TimestampTz => Form::Int8,
            TypeKind::Float4 => Form::Float4,
            TypeKind::Float8 => Form::Float8,
            TypeKind::Text | TypeKind::Varchar | TypeKind::Uuid => Form::Equal,
            _ => Form::Kept,
        }
    }

    /// The values, as the index has them, of which `x op value` is true; none if it cannot tell.
    fn within(self, op: BinaryOp, value: &Datum) -> Option<Vec<(i64, i64)>> {
        let (least, most) = (i64::MIN, i64::MAX);
        let n = match (self, value) {
            (Form::Bool, Datum::Bool(b)) => (*b).into(),
            (Form::Int2, Datum::Int2(n)) => (*n).into(),
            (Form::Int4, Datum::Int4(n) | Datum::Date(n)) => (*n).into(),
            (Form::Int8, Datum::Int8(n) | Datum::Timestamp(n) | Datum::TimestampTz(n)) => *n,
            (Form::Float4, Datum::Float4(x)) => return Some(self.floats(op, f64::from(*x))),
            (Form::Float8, Datum::Float8(x)) => return Some(self.floats(op, *x)),
            _ => return None,
        };
        let range = match op {
            BinaryOp::Eq => Some((n, n)),
            BinaryOp::Lt => n.checked_sub(1).map(|n| (least, n)),
            BinaryOp::Le => Some((least, n)),
            BinaryOp::Gt => n.checked_add(1).map(|n| (n, most)),
            BinaryOp::Ge => Some((n, most)),
            _ => return None,
        };
        Some(range.into_iter().collect())
    }

    /// The same of floats: SQL's zeros are equal, and all that are no number are equal and above all others.
    fn floats(self, op: BinaryOp, x: f64) -> Vec<(i64, i64)> {
        let of = |x: f64| match self {
            Form::Float4 => i64::from(rising4((x as f32).to_bits().cast_signed())),
            _ => rising8(x.to_bits().cast_signed()),
        };
        let (least, most) = (of(f64::NEG_INFINITY), of(f64::INFINITY));
        let no_number = [(i64::MIN, least - 1), (most + 1, i64::MAX)];
        let (from, to) = match x {
            // It equals none of them.
            x if x.is_nan() => (most + 1, most),
            0.0 => (of(-0.0), of(0.0)),
            x => (of(x), of(x)),
        };
        let numbers = match op {
            BinaryOp::Eq => (from, to),
            BinaryOp::Lt => (least, from - 1),
            BinaryOp::Le => (least, to),
            BinaryOp::Gt => (to + 1, most),
            _ => (from, most),
        };
        let above = match op {
            BinaryOp::Eq | BinaryOp::Le => x.is_nan(),
            BinaryOp::Gt => !x.is_nan(),
            BinaryOp::Ge => true,
            _ => false,
        };
        let some = [numbers].into_iter().filter(|(from, to)| from <= to);
        some.chain(no_number.into_iter().filter(|_| above))
            .collect()
    }

    fn kind(self) -> Kind {
        match self {
            Form::Kept => Kind::Kept,
            Form::Equal => Kind::Equal,
            _ => Kind::Ordered,
        }
    }

    /// What the index has for a value stored as `bytes`; none if they are no such value.
    fn value(self, bytes: &[u8]) -> Option<Value<'_>> {
        let n = match self {
            Form::Kept | Form::Equal => return Some(Value::Bytes(bytes)),
            Form::Bool => i8::from_le_bytes(bytes.try_into().ok()?).into(),
            Form::Int2 => i16::from_le_bytes(bytes.try_into().ok()?).into(),
            Form::Int4 => i32::from_le_bytes(bytes.try_into().ok()?).into(),
            Form::Int8 => i64::from_le_bytes(bytes.try_into().ok()?),
            Form::Float4 => rising4(i32::from_le_bytes(bytes.try_into().ok()?)).into(),
            Form::Float8 => rising8(i64::from_le_bytes(bytes.try_into().ok()?)),
        };
        Some(Value::Number(n))
    }

    /// Appends the bytes that the index has the number `n` for.
    fn stored(self, n: i64, out: &mut Vec<u8>) {
        match self {
            Form::Kept | Form::Equal => {}
            Form::Bool => out.push(n as u8),
            Form::Int2 => out.extend((n as i16).to_le_bytes()),
            Form::Int4 => out.extend((n as i32).to_le_bytes()),
            Form::Int8 => out.extend(n.to_le_bytes()),
            // Both ways are the same.
            Form::Float4 => out.extend(rising4(n as i32).to_le_bytes()),
            Form::Float8 => out.extend(rising8(n).to_le_bytes()),
        }
    }
}

/// The bits of a `float4` as a number that rises with it, as for `f32::total_cmp`: the greater those of a negative
/// one, the less it is.
fn rising4(bits: i32) -> i32 {
    bits ^ (bits >> 31) & i32::MAX
}

fn rising8(bits: i64) -> i64 {
    bits ^ (bits >> 63) & i64::MAX
}

/// More values than this one condition is not compared with in the index.
const MOST_VALUES: usize = 1 << 10;

/// About how many bytes the conditions `beside` take as the index takes them.
pub(crate) fn weight(beside: &[Beside<Vec<Datum>>]) -> usize {
    let value = |v: &Datum| 48 + v.bytes().map_or(0, <[u8]>::len);
    let one = |b: &Beside<Vec<Datum>>| match &b.test {
        Test::Is(_, values) if values.len() <= MOST_VALUES => values.iter().map(value).sum(),
        _ => 0,
    };
    beside.iter().map(one).sum()
}

/// The columns of one index.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Included {
    forms: Vec<Form>,
    kinds: Vec<Kind>,
    places: Places,
}

impl Included {
    fn of_parts(forms: Vec<Form>, places: Places) -> Option<Included> {
        let kinds = forms.iter().map(|f| f.kind()).collect();
        (forms.len() == places.count()).then_some(Included {
            forms,
            kinds,
            places,
        })
    }

    /// The columns `included` of `table`. None if it cannot be said, as rows that lack them have too much
    /// in them.
    pub(crate) fn of(table: &TableRef, included: &[usize]) -> Option<Included> {
        let kinds = || table.columns.iter().map(|c| c.ty.kind);
        let short = table.short.as_deref();
        let places = Places::new(kinds(), included, short)?;
        let forms = included
            .iter()
            .map(|c| Some(Form::of(table.columns.get(*c)?.ty.kind)));
        let all = Included::of_parts(forms.collect::<Option<_>>()?, places)?;
        (all.places.lacked() <= LONGEST).then_some(all)
    }

    pub(crate) fn kinds(&self) -> &[Kind] {
        &self.kinds
    }

    /// Appends the value `at` of column `n`, which is of type `kind` and which the index gave as `values`, as a
    /// row has it. False if it is null.
    #[inline]
    pub(crate) fn put(
        &self,
        (n, kind): (usize, TypeKind),
        (values, at): (&columns::Column, usize),
        out: &mut Vec<u8>,
    ) -> pscale_exec::Result<bool> {
        match self.kinds[n] {
            Kind::Ordered if values.valid[at] => self.forms[n].stored(values.numbers[at], out),
            Kind::Ordered => return Ok(false),
            _ => match values.bytes_at(at) {
                Some(bytes) => row::put(kind, bytes, out)?,
                None => return Ok(false),
            },
        }
        Ok(true)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.forms.is_empty()
    }

    /// Appends it, for [`Included::read`].
    pub(super) fn write(&self, out: &mut Vec<u8>) {
        self.places.write(out);
        out.extend(self.forms.iter().map(|f| *f as u8));
    }

    /// Reads what [`Included::write`] appended, off the start of `bytes`.
    pub(super) fn read(bytes: &mut &[u8]) -> Option<Included> {
        let places = Places::read(bytes)?;
        let (forms, rest) = bytes.split_at_checked(places.count())?;
        *bytes = rest;
        let forms = forms
            .iter()
            .map(|f| Form::ALL.get(usize::from(*f)).copied());
        Included::of_parts(forms.collect::<Option<_>>()?, places)
    }

    /// The conditions `beside`, on a table of which these are the columns `included`, as the index takes them,
    /// and whether they are all there: it can tell nothing of some.
    pub(crate) fn conditions(
        &self,
        included: &[usize],
        beside: &[Beside<Vec<Datum>>],
    ) -> (Vec<Condition>, bool) {
        let one = |b: &Beside<Vec<Datum>>| {
            let column = included.iter().position(|c| *c == b.column)?;
            let form = *self.forms.get(column)?;
            let test = match &b.test {
                Test::IsNull => columns::Test::IsNull,
                Test::IsNotNull => columns::Test::NotNull,
                Test::Is(_, values) if values.len() > MOST_VALUES => return None,
                Test::Is(BinaryOp::Eq, values) if form == Form::Equal => {
                    let bytes = |v: &Datum| match v {
                        Datum::Uuid(u) => Some(u.to_vec()),
                        v => v.bytes().map(<[u8]>::to_vec),
                    };
                    let mut all = values.iter().map(bytes).collect::<Option<Vec<_>>>()?;
                    // The index has no longer one, and says so of a row that does.
                    all.retain(|v| v.len() <= columns::MOST_BYTES);
                    columns::Test::Among(all)
                }
                Test::Is(op, values) => {
                    let ranges = values.iter().map(|v| form.within(*op, v));
                    let ranges: Vec<_> = ranges.collect::<Option<_>>()?;
                    columns::Test::Within(ranges.concat())
                }
            };
            Some(Condition { column, test })
        };
        let all: Vec<_> = beside.iter().filter_map(one).collect();
        let is_all = all.len() == beside.len();
        (all, is_all)
    }

    /// Whether all of `conditions` may hold for `row`; also where that is an error.
    pub(crate) fn may_hold(&self, row: &[u8], conditions: &[Condition]) -> bool {
        let all = |values: Vec<Value<'_>>| conditions.iter().all(|c| c.may_hold(&values));
        conditions.is_empty() || self.values(row).map_or(true, all)
    }

    /// What `row` has in them.
    pub(crate) fn values<'a>(&'a self, row: &'a [u8]) -> Result<Vec<Value<'a>>, Unread> {
        if self.is_empty() {
            return Ok(Vec::new());
        }
        // ALLOC: two short lists, at most 31 values each.
        let mut found = Vec::with_capacity(self.forms.len());
        self.places.find(row, &mut found)?;
        let value = |(f, v): (&Form, &Option<&'a [u8]>)| match v {
            Some(bytes) => f.value(bytes).ok_or("a value of another length"),
            None => Ok(Value::Null),
        };
        let values = self.forms.iter().zip(&found).map(value);
        Ok(values.collect::<Result<_, _>>()?)
    }
}

#[cfg(test)]
mod tests;
