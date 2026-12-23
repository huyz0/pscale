//! `json_to_record`, `json_to_recordset` and their `jsonb` kin: the columns
//! that a query declares, from the values of the keys of the same names.

use super::Args;
use super::members::At;
use super::populate::{Val, Work, put};
use crate::arrays::hash;
use crate::batch::Column;
use crate::error::{ExecError, Result, SqlState};
use crate::eval::room::{FREE, Room};
use crate::func::kernel::Out;
use crate::memory::Reservation;
use crate::scalar::eval::Env;
use crate::scalar::json::get::{Scan, resolvable, with_string};
use crate::types::TypeKind;
use crate::types::array::ArrayRef;
use crate::types::jsonb::{JsonbRef, Place, Shape};

/// A function that makes records of a document's objects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Records {
    /// Whether the document is an array of objects, or is one.
    pub set: bool,
    /// Whether it is a `jsonb`, or a `json`.
    pub binary: bool,
}

/// Buffers for one record after another.
#[derive(Debug, Default)]
pub(super) struct Fields {
    /// Where in an object the value of each column is.
    found: Vec<Option<(usize, usize)>>,
    /// A text on its way to a value.
    scratch: Vec<u8>,
    /// The dimensions of an array.
    dims: Vec<(Option<i32>, i32)>,
    /// What `scratch` is counted as.
    held: Option<Reservation>,
    /// The columns' names, an array.
    names: Vec<u8>,
    /// A table of the columns by the hash of their names, open addressed, at
    /// most half full: the hash's lower half, and the column's number from 1.
    slots: Vec<(u32, u32)>,
}

impl Fields {
    /// Lends the buffers to one record.
    fn work<'b>(&mut self, env: &Env<'b>) -> Work<'b> {
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.clear();
        Work {
            scratch: Out::over(scratch, Room::of(env.budget, self.held.take())),
            dims: std::mem::take(&mut self.dims),
        }
    }

    /// Takes them back.
    fn keep(&mut self, work: Work<'_>) {
        let (scratch, room) = work.scratch.parts();
        (self.scratch, self.held) = (scratch, room.held());
        self.dims = work.dims;
    }

    /// Keeps small buffers alone, which are not counted.
    pub(super) fn release(&mut self) {
        self.held = None;
        if self.scratch.capacity() > FREE {
            self.scratch = Vec::new();
        }
        if self.dims.capacity() * size_of::<(Option<i32>, i32)>() > FREE {
            self.dims = Vec::new();
        }
    }

    /// Learns the columns' names, which are mostly those it knows.
    fn learn(&mut self, names: &[u8]) {
        if self.names == names {
            return;
        }
        self.names.clear();
        self.names.extend_from_slice(names);
        let names = ArrayRef::of(names);
        self.slots.clear();
        self.slots
            .resize((2 * names.len().max(1)).next_power_of_two(), (0, 0));
        for i in 0..names.len() {
            let hash = hash(names.item(i).unwrap_or_default());
            let mut at = self.slot(hash);
            while self.slots[at].1 != 0 {
                at = (at + 1) & (self.slots.len() - 1);
            }
            self.slots[at] = (hash as u32, i as u32 + 1);
        }
    }

    /// Where a hash's first slot is; there are at least two.
    #[inline]
    fn slot(&self, hash: u64) -> usize {
        (hash >> (64 - self.slots.len().trailing_zeros())) as usize
    }

    /// The column with this name.
    #[inline]
    fn column(&self, names: &ArrayRef<'_>, key: &[u8]) -> Option<usize> {
        let hash = hash(key);
        let mut at = self.slot(hash);
        loop {
            let (low, column) = self.slots[at];
            let column = (column as usize).checked_sub(1)?;
            if low == hash as u32 && names.item(column) == Some(key) {
                return Some(column);
            }
            at = (at + 1) & (self.slots.len() - 1);
        }
    }
}

/// The place behind the only record.
const GIVEN: usize = usize::MAX;

impl Records {
    /// The function with this `pg_proc` OID.
    pub(super) fn by_oid(oid: u32) -> Option<Records> {
        let (set, binary) = match oid {
            3204 => (false, false),
            3205 => (true, false),
            3490 => (false, true),
            3491 => (true, true),
            _ => return None,
        };
        Some(Records { set, binary })
    }

    /// Whether it takes `args`: the document and the names of the columns.
    pub(super) fn takes(self, args: &[TypeKind]) -> bool {
        let from = if self.binary {
            TypeKind::Jsonb
        } else {
            TypeKind::Json
        };
        matches!(args, [doc, names] if *doc == from && TypeKind::Text.array() == Some(*names))
    }

    /// Before the first record.
    pub(super) fn start(self, args: Args<'_>) -> Result<At> {
        let b = args.columns[0].values.bytes(args.row);
        if self.binary {
            let doc = JsonbRef::of(b);
            self.check(doc.shape())?;
            return Ok(if self.set {
                At::Entry(Place::new(doc).parts())
            } else {
                At::Text(0)
            });
        }
        let mut s = Scan { text: b, at: 0 };
        s.blanks();
        let shape = match s.peek() {
            Some(b'{') => Shape::Object,
            Some(b'[') => Shape::Array,
            _ => {
                resolvable(b)?;
                Shape::Scalar
            }
        };
        self.check(shape)?;
        Ok(At::Text(s.at + usize::from(self.set)))
    }

    #[inline]
    fn check(self, shape: Shape) -> Result<()> {
        if (shape == Shape::Array) == self.set && shape != Shape::Scalar {
            return Ok(());
        }
        Err(self.wrong(shape))
    }

    #[cold]
    fn wrong(self, shape: Shape) -> ExecError {
        let what = match shape {
            _ if self.set && self.binary => "a non-array",
            Shape::Scalar => "a scalar",
            Shape::Object => "an object",
            Shape::Array => "an array",
        };
        let name = if self.set {
            self.name()
        } else {
            "populate_composite"
        };
        let message = format!("cannot call {name} on {what}");
        ExecError::new(SqlState::InvalidParameterValue, message)
    }

    fn name(self) -> &'static str {
        if self.binary {
            "jsonb_to_recordset"
        } else {
            "json_to_recordset"
        }
    }

    #[cold]
    fn no_object(self) -> ExecError {
        let message = format!("argument of {} must be an array of objects", self.name());
        ExecError::new(SqlState::InvalidParameterValue, message)
    }

    /// Appends up to `room` records, and says how many.
    pub(super) fn fill(
        self,
        at: &mut At,
        args: Args<'_>,
        fields: &mut Fields,
        out: &mut [Column],
        room: usize,
        env: &Env<'_>,
    ) -> Result<usize> {
        let [doc, names] = [0, 1].map(|i| args.columns[i].values.bytes(args.row));
        if !self.binary {
            fields.learn(names);
        }
        let names = ArrayRef::of(names);
        for n in 0..room {
            match self.next(at, doc)? {
                Some(Val::Text(object)) => {
                    // The whole document says better where the bad one is.
                    resolvable(object).or_else(|_| resolvable(doc))?;
                    scanned(object, &names, fields, out, env)?;
                }
                Some(Val::Item(object)) => {
                    let object = JsonbRef::of(object.bytes);
                    let mut work = fields.work(env);
                    for (i, c) in out.iter_mut().enumerate() {
                        let name = names.item(i).unwrap_or_default();
                        put(object.get(name).map(Val::Item), c, name, &mut work, env)?;
                    }
                    fields.keep(work);
                }
                None => return Ok(n),
            }
        }
        Ok(room)
    }

    /// The object that is next.
    fn next<'a>(self, at: &mut At, doc: &'a [u8]) -> Result<Option<Val<'a>>> {
        use crate::types::jsonb::Item;
        if !self.set {
            let At::Text(from) = std::mem::replace(at, At::Text(GIVEN)) else {
                return Ok(None);
            };
            return Ok(match doc.get(from..) {
                None => None,
                Some(_) if self.binary => Some(Val::Item(Item::nested(doc))),
                Some(object) => Some(Val::Text(object)),
            });
        }
        match at {
            At::Entry(parts) => {
                let mut place = Place::at(JsonbRef::of(doc), *parts);
                if place.is_last() {
                    return Ok(None);
                }
                let item = place.value();
                *parts = place.parts();
                match item.container() {
                    Some(c) if c.shape() == Shape::Object => Ok(Some(Val::Item(item))),
                    _ => Err(self.no_object()),
                }
            }
            At::Text(at) => {
                let mut s = Scan { text: doc, at: *at };
                let next = s.element();
                *at = s.at;
                match next {
                    Some([b'{', ..]) | None => Ok(next.map(Val::Text)),
                    Some(string @ [b'"', ..]) => {
                        resolvable(string).or_else(|_| resolvable(doc))?;
                        Err(self.no_object())
                    }
                    _ => Err(self.no_object()),
                }
            }
        }
    }
}

/// Appends the record of an object in a `json`. Of keys that are there twice
/// the last counts.
fn scanned(
    object: &[u8],
    names: &ArrayRef<'_>,
    fields: &mut Fields,
    out: &mut [Column],
    env: &Env<'_>,
) -> Result<()> {
    let mut found = std::mem::take(&mut fields.found);
    found.clear();
    found.resize(out.len(), None);
    let mut s = Scan {
        text: object,
        at: 1,
    };
    // Mostly the keys come in the order of the columns.
    let mut likely = 0;
    while s.member() {
        let (quoted, escapes) = s.key();
        let find = |key: &[u8]| {
            let next = likely < names.len() && names.item(likely) == Some(key);
            if next {
                Some(likely)
            } else {
                fields.column(names, key)
            }
        };
        let column = match quoted {
            [_, key @ .., _] if !escapes => find(key),
            _ => with_string(quoted, find),
        };
        let from = s.at;
        s.value();
        if let Some(i) = column {
            found[i] = Some((from, s.at));
            likely = i + 1;
        }
    }
    let mut work = fields.work(env);
    for (i, c) in out.iter_mut().enumerate() {
        let value = found[i].and_then(|(from, to)| object.get(from..to));
        let name = names.item(i).unwrap_or_default();
        put(value.map(Val::Text), c, name, &mut work, env)?;
    }
    fields.keep(work);
    fields.found = found;
    Ok(())
}
