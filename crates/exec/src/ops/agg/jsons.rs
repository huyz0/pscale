//! `json_agg`, `json_object_agg` and their kin over the rows of one group.

use crate::batch::{Column, Values};
use crate::error::{ExecError, Result, SqlState};
use crate::eval::room::Room;
use crate::expr::JsonAgg;
use crate::func::kernel::Out;
use crate::memory::MemoryBudget;
use crate::scalar::Style;
use crate::scalar::json::make::{Maker, is_kept};
use crate::types::TypeKind;
use crate::types::jsonb::{Builder, Rules, Shape, build};

/// Makes the documents of one aggregate.
pub(super) struct Jsons<'e> {
    what: JsonAgg,
    style: &'e Style,
    budget: Option<&'e MemoryBudget>,
    text: String,
    /// A packed value.
    value: Vec<u8>,
}

/// How many rows are touched at a time.
const AHEAD: usize = 32;

/// Reads a byte of each of these rows. A group's rows are all over its columns: read together,
/// memory is waited for once, and not once for each of them.
#[inline(never)]
fn touch(c: &Column, rows: &[u32]) {
    macro_rules! each {
        ($v:expr) => {
            rows.iter().fold(0, |x, r| x ^ $v[*r as usize] as u8)
        };
    }
    let read = match &c.values {
        Values::Bytes { offsets, data } => rows.iter().fold(0, |x, r| {
            // An empty value at the end has no byte.
            x ^ data.get(offsets[*r as usize] as usize).unwrap_or(&0)
        }),
        Values::Bool(v) => each!(v),
        Values::I16(v) => each!(v),
        Values::I32(v) => each!(v),
        Values::I64(v) => each!(v),
        Values::F32(v) => each!(v),
        Values::F64(v) => each!(v),
        Values::U128(v) => each!(v),
        // These take longer to print than to read.
        Values::Interval(_) | Values::Numeric(_) => 0,
    };
    std::hint::black_box(read);
}

/// Row `r`'s value, packed, in `room` if the column has it otherwise.
#[inline]
fn packed<'c>(c: &'c Column, r: usize, room: &'c mut Vec<u8>) -> Option<&'c [u8]> {
    if !c.is_valid(r) {
        return None;
    }
    if let Values::Bytes { .. } = c.values {
        return Some(c.values.bytes(r));
    }
    room.clear();
    c.pack(r, room);
    Some(room)
}

impl<'e> Jsons<'e> {
    pub(super) fn new(what: JsonAgg, style: &'e Style, budget: &'e MemoryBudget) -> Jsons<'e> {
        Jsons {
            what,
            style,
            budget: Some(budget),
            text: String::new(),
            value: Vec::new(),
        }
    }

    /// Writes the document of `rows`, of which there are some.
    pub(super) fn write(
        &mut self,
        columns: &[Column],
        rows: &[u32],
        out: &mut Out<'_>,
    ) -> Result<()> {
        let values = &columns[usize::from(self.what.object)];
        let keys = self.what.object.then(|| &columns[0]);
        let rows = rows.chunks(AHEAD).flat_map(|rows| {
            keys.into_iter()
                .chain([values])
                .for_each(|c| touch(c, rows));
            rows.iter().map(|r| *r as usize)
        });
        let strict = self.what.strict;
        let (value, what) = (&mut self.value, self.what);
        let mut make = Maker {
            style: self.style,
            budget: self.budget,
            text: &mut self.text,
        };
        match (keys, what.binary) {
            (None, false) => {
                out.byte(b'[')?;
                let mut first = true;
                let nested = matches!(values.ty.kind, TypeKind::Array(_) | TypeKind::Record);
                for r in rows.filter(|r| !strict || values.is_valid(*r)) {
                    if !first {
                        let apart = nested && values.is_valid(r);
                        out.put(if apart { b", \n " } else { b", " })?;
                    }
                    first = false;
                    make.json(values.ty.kind, packed(values, r, value), out)?;
                }
                out.byte(b']')
            }
            (None, true) => build(out, |to| {
                to.begin(Shape::Array)?;
                for r in rows.filter(|r| !strict || values.is_valid(*r)) {
                    note(&mut make, values, r, value, to)?;
                }
                to.end();
                Ok(())
            }),
            (Some(keys), false) => {
                let mut seen = what.unique.then(|| Keys::new(self.budget));
                let done = (|| {
                    out.put(b"{ ")?;
                    let mut first = true;
                    for r in rows {
                        let Some(key) = packed(keys, r, value) else {
                            let message = "null value not allowed for object key";
                            return Err(ExecError::new(SqlState::NullValueNotAllowed, message));
                        };
                        let skip = strict && !values.is_valid(r);
                        if skip && seen.is_none() {
                            continue;
                        }
                        let before = out.len();
                        if !(first || skip) {
                            out.put(b", ")?;
                        }
                        let from = out.len();
                        make.json_key(keys.ty.kind, key, out)?;
                        if let Some(seen) = &mut seen {
                            seen.add(&out.written()[from..])?;
                        }
                        if skip {
                            out.cut(before);
                            continue;
                        }
                        first = false;
                        out.put(b" : ")?;
                        make.json(values.ty.kind, packed(values, r, value), out)?;
                    }
                    out.put(b" }")
                })();
                // A key that was there comes before what is wrong behind it.
                seen.map_or(Ok(()), Keys::check)?;
                done
            }
            (Some(keys), true) => build(out, |to| {
                to.rules(Rules {
                    unique: what.unique,
                    no_nulls: strict,
                });
                to.begin(Shape::Object)?;
                for r in rows {
                    if !keys.is_valid(r) {
                        let message = "field name must not be null";
                        return Err(ExecError::new(SqlState::InvalidParameterValue, message));
                    }
                    if strict && !what.unique && !values.is_valid(r) {
                        continue;
                    }
                    let kind = keys.ty.kind;
                    match &keys.values {
                        Values::Bytes { .. } if is_kept(kind) => {
                            make.jsonb_key(kind, keys.values.bytes(r), to)?;
                        }
                        _ => {
                            let key = packed(keys, r, value).unwrap_or_default();
                            make.jsonb_key_fixed(kind, key, to)?;
                        }
                    }
                    note(&mut make, values, r, value, to)?;
                }
                to.end();
                Ok(())
            }),
        }
    }
}

/// Notes the value of row `r`.
#[inline]
fn note<'c>(
    make: &mut Maker<'_, '_>,
    values: &'c Column,
    r: usize,
    room: &mut Vec<u8>,
    to: &mut Builder<'c, '_>,
) -> Result<()> {
    let kind = values.ty.kind;
    if !values.is_valid(r) {
        return make.jsonb(kind, None, to);
    }
    if let Values::Bytes { .. } = values.values {
        return make.jsonb(kind, Some(values.values.bytes(r)), to);
    }
    room.clear();
    values.pack(r, room);
    make.jsonb_fixed(kind, room, to)
}

/// The keys of an object as they are written, to find one that is there
/// twice.
struct Keys<'b> {
    text: Vec<u8>,
    ends: Vec<usize>,
    room: Room<'b>,
}

impl<'b> Keys<'b> {
    fn new(budget: Option<&'b MemoryBudget>) -> Keys<'b> {
        Keys {
            text: Vec::new(),
            ends: vec![0],
            room: Room::new(budget),
        }
    }

    fn add(&mut self, key: &[u8]) -> Result<()> {
        // The order they are sorted in takes four bytes each.
        let text = self.text.len() + key.len();
        self.room.grow(2 * text + 24 * (self.ends.len() + 1))?;
        self.text.extend_from_slice(key);
        self.ends.push(self.text.len());
        Ok(())
    }

    fn key(&self, i: u32) -> &[u8] {
        let i = i as usize;
        &self.text[self.ends[i]..self.ends[i + 1]]
    }

    /// `22030` for the first that was there before.
    fn check(self) -> Result<()> {
        let mut order: Vec<u32> = (0..self.ends.len() as u32 - 1).collect();
        order.sort_unstable_by(|a, b| self.key(*a).cmp(self.key(*b)).then(a.cmp(b)));
        let pairs = order.windows(2);
        let again = pairs
            .filter(|p| self.key(p[0]) == self.key(p[1]))
            .map(|p| p[1]);
        match again.min() {
            None => Ok(()),
            Some(i) => Err(ExecError::new(
                SqlState::DuplicateJsonKey,
                format!(
                    "duplicate JSON object key value: {}",
                    String::from_utf8_lossy(self.key(i))
                ),
            )),
        }
    }
}
