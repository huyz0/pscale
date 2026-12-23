//! `json_each`, `json_array_elements`, `json_object_keys` and their kin: the
//! members of a document, read from where they stand in it.

use super::Args;
use crate::batch::{Column, Values};
use crate::bitmap::Bitmap;
use crate::error::{ExecError, Result, SqlState};
use crate::eval::room::Room;
use crate::func::kernel::Out;
use crate::scalar::eval::Env;
use crate::scalar::json::get::{Scan, give, give_text, resolvable, value_text, with_string};
use crate::types::jsonb::{JsonbRef, Place, Shape};
use crate::types::{SqlType, TypeKind};

/// What a function gives of a document's members.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// Each key of an object and its value.
    Pairs,
    /// Each element of an array.
    Elements,
    /// Each key of an object.
    Keys,
}

/// A function that gives the members of a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Members {
    /// What it gives.
    pub part: Part,
    /// Whether the document is a `jsonb`, or a `json`.
    pub binary: bool,
    /// Whether values are given as `->>` gives them.
    pub text: bool,
}

const fn pair(value: SqlType) -> [(&'static str, SqlType); 2] {
    [("key", SqlType::TEXT), ("value", value)]
}

static TEXTS: [(&str, SqlType); 2] = pair(SqlType::TEXT);
static JSONS: [(&str, SqlType); 2] = pair(SqlType::JSON);
static JSONBS: [(&str, SqlType); 2] = pair(SqlType::JSONB);

/// Where the next member is.
#[derive(Clone, Copy, Debug)]
pub(crate) enum At {
    /// In a `json`: what comes before it.
    Text(usize),
    /// In a `jsonb`: its number, and where its key and its value start.
    Entry([usize; 3]),
}

impl Members {
    /// The function with this `pg_proc` OID.
    pub(super) fn by_oid(oid: u32) -> Option<Members> {
        let (part, binary, text) = match oid {
            3958 => (Part::Pairs, false, false),
            3959 => (Part::Pairs, false, true),
            3208 => (Part::Pairs, true, false),
            3932 => (Part::Pairs, true, true),
            3955 => (Part::Elements, false, false),
            3969 => (Part::Elements, false, true),
            3219 => (Part::Elements, true, false),
            3465 => (Part::Elements, true, true),
            3957 => (Part::Keys, false, true),
            3931 => (Part::Keys, true, true),
            _ => return None,
        };
        Some(Members { part, binary, text })
    }

    /// Its columns that have names.
    pub(super) fn columns(self) -> &'static [(&'static str, SqlType)] {
        let both = match (self.text, self.binary) {
            (true, _) => &TEXTS,
            (_, true) => &JSONBS,
            _ => &JSONS,
        };
        match self.part {
            Part::Pairs => both,
            Part::Elements => &both[1..],
            Part::Keys => &[],
        }
    }

    /// Whether it takes `args` and gives `cols`.
    pub(super) fn takes(self, args: &[TypeKind], cols: &[TypeKind]) -> bool {
        let (from, value) = match self.binary {
            true => (TypeKind::Jsonb, TypeKind::Jsonb),
            false => (TypeKind::Json, TypeKind::Json),
        };
        let value = if self.text { TypeKind::Text } else { value };
        let gives: &[TypeKind] = match self.part {
            Part::Pairs => &[TypeKind::Text, value],
            Part::Elements | Part::Keys => &[value],
        };
        args == [from] && cols == gives
    }

    /// Before the first member of the document that is the argument.
    pub(super) fn start(self, args: Args<'_>) -> Result<At> {
        let b = args.columns[0].values.bytes(args.row);
        if self.binary {
            let doc = JsonbRef::of(b);
            self.check(doc.shape())?;
            return Ok(At::Entry(Place::new(doc).parts()));
        }
        let mut s = Scan { text: b, at: 0 };
        s.blanks();
        let shape = match s.peek() {
            Some(b'{') => Shape::Object,
            Some(b'[') => Shape::Array,
            _ => Shape::Scalar,
        };
        // Escapes are resolved for a key or a text. Postgres comes by those
        // of a scalar before it finds that it is one.
        let resolves = self.part != Part::Elements || self.text;
        if resolves && shape == Shape::Scalar {
            resolvable(b)?;
        }
        self.check(shape)?;
        if resolves {
            resolvable(b)?;
        }
        Ok(At::Text(s.at + 1))
    }

    /// Whether a document of this shape has such members.
    #[inline]
    fn check(self, shape: Shape) -> Result<()> {
        let wanted = match self.part {
            Part::Elements => Shape::Array,
            Part::Pairs | Part::Keys => Shape::Object,
        };
        if shape == wanted {
            Ok(())
        } else {
            Err(self.wrong(shape))
        }
    }

    #[cold]
    fn wrong(self, shape: Shape) -> ExecError {
        let b = if self.binary { "b" } else { "" };
        let text = if self.text { "_text" } else { "" };
        let scalar = shape == Shape::Scalar;
        let message = match (self.part, self.binary) {
            (Part::Pairs, true) => format!("cannot call jsonb_each{text} on a non-object"),
            (Part::Pairs, false) if scalar => "cannot deconstruct a scalar".into(),
            (Part::Pairs, false) => "cannot deconstruct an array as an object".into(),
            (Part::Elements, true) => format!(
                "cannot extract elements from {}",
                if scalar { "a scalar" } else { "an object" }
            ),
            (Part::Elements, false) => format!(
                "cannot call json_array_elements{text} on a {}",
                if scalar { "scalar" } else { "non-array" }
            ),
            (Part::Keys, _) => format!(
                "cannot call json{b}_object_keys on {}",
                if scalar { "a scalar" } else { "an array" }
            ),
        };
        ExecError::new(SqlState::InvalidParameterValue, message)
    }

    /// Appends up to `room` members, and says how many.
    pub(super) fn fill(
        self,
        at: &mut At,
        args: Args<'_>,
        out: &mut [Column],
        room: usize,
        env: &Env<'_>,
    ) -> Result<usize> {
        let (keys, values) = match (self.part, out) {
            (Part::Pairs, [keys, values]) => (Some(keys), Some(values)),
            (Part::Keys, [keys]) => (Some(keys), None),
            (Part::Elements, [values]) => (None, Some(values)),
            (_, out) => unreachable!("{self:?} does not give {} columns", out.len()),
        };
        let mut keys = keys.map(|c| Strings::of(c, env));
        let mut values = values.map(|c| Strings::of(c, env));
        let b = args.columns[0].values.bytes(args.row);
        let n = match at {
            At::Entry(parts) => {
                let mut place = Place::at(JsonbRef::of(b), *parts);
                let n = self.entries(&mut place, &mut keys, &mut values, room);
                *parts = place.parts();
                n
            }
            At::Text(at) => {
                let mut scan = Scan { text: b, at: *at };
                let n = self.scanned(&mut scan, &mut keys, &mut values, room);
                *at = scan.at;
                n
            }
        };
        let good = n.is_ok();
        [keys, values]
            .into_iter()
            .flatten()
            .for_each(|s| s.close(good));
        n
    }

    fn entries(
        self,
        place: &mut Place<'_>,
        keys: &mut Option<Strings<'_, '_>>,
        values: &mut Option<Strings<'_, '_>>,
        room: usize,
    ) -> Result<usize> {
        let object = self.part != Part::Elements;
        let mut n = 0;
        while n < room && !place.is_last() {
            if object {
                let key = place.key();
                if let Some(keys) = keys {
                    keys.row(|out| out.put(key).map(|()| true))?;
                }
            }
            let value = place.value();
            if let Some(values) = values {
                values.row(|out| match self.text {
                    true => give_text(Some(value), out),
                    false => give(Some(value), out),
                })?;
            }
            n += 1;
        }
        Ok(n)
    }

    fn scanned(
        self,
        s: &mut Scan<'_>,
        keys: &mut Option<Strings<'_, '_>>,
        values: &mut Option<Strings<'_, '_>>,
        room: usize,
    ) -> Result<usize> {
        let object = self.part != Part::Elements;
        for n in 0..room {
            s.blanks();
            if s.peek() == Some(b',') {
                s.at += 1;
                s.blanks();
            }
            if matches!(s.peek(), None | Some(b']' | b'}')) {
                return Ok(n);
            }
            if object {
                let (quoted, escapes) = s.key();
                if let Some(keys) = keys {
                    keys.row(|out| {
                        match (escapes, quoted) {
                            (false, [_, key @ .., _]) => out.put(key),
                            _ => with_string(quoted, |key| out.put(key)),
                        }
                        .map(|()| true)
                    })?;
                }
            }
            let value = s.value();
            if let Some(values) = values {
                values.row(|out| match self.text {
                    true => value_text(value, out),
                    false => out.put(value).map(|()| true),
                })?;
            }
        }
        Ok(room)
    }
}

/// A column of strings that rows are written behind.
struct Strings<'c, 'b> {
    column: &'c mut Column,
    out: Out<'b>,
    /// How many rows it had, and their bytes.
    before: (usize, usize),
}

impl<'c, 'b> Strings<'c, 'b> {
    fn of(column: &'c mut Column, env: &Env<'b>) -> Strings<'c, 'b> {
        let len = column.len();
        let Values::Bytes { data, .. } = &mut column.values else {
            unreachable!("{} is not stored so", column.ty)
        };
        let before = (len, data.len());
        let out = Out::over(std::mem::take(data), Room::new(env.budget));
        Strings {
            column,
            out,
            before,
        }
    }

    /// Has `f` write a row's value; false if it is null.
    #[inline]
    fn row(&mut self, f: impl FnOnce(&mut Out<'b>) -> Result<bool>) -> Result<()> {
        self.out.begin();
        let valid = f(&mut self.out)?;
        let end = self.out.end()?;
        let Values::Bytes { offsets, .. } = &mut self.column.values else {
            unreachable!("{} is not stored so", self.column.ty)
        };
        let len = offsets.len() - 1;
        offsets.push(end);
        match &mut self.column.validity {
            Some(bits) => bits.push(valid),
            None if valid => {}
            none => none.insert(Bitmap::all_set(len)).push(false),
        }
        Ok(())
    }

    /// Gives the column its rows, or if they are not `good` those it had.
    fn close(self, good: bool) {
        let (mut bytes, room) = self.out.parts();
        let Column {
            values: Values::Bytes { offsets, data },
            validity,
            charge,
            ..
        } = self.column
        else {
            unreachable!("it was one of strings")
        };
        if !good {
            bytes.truncate(self.before.1);
            offsets.truncate(self.before.0 + 1);
            if let Some(bits) = validity {
                let mut had = Bitmap::all_set(0);
                (0..self.before.0).for_each(|i| had.push(bits.get(i)));
                *bits = had;
            }
        }
        *data = bytes;
        if let Some(held) = room.charge() {
            *charge = Some(held);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Gen, Paths, SetFunc};
    use super::*;
    use crate::memory::MemoryBudget;
    use crate::scalar::ops::parse;
    use crate::types::Datum;

    const FUNCS: [u32; 10] = [3958, 3959, 3208, 3932, 3955, 3969, 3219, 3465, 3957, 3931];

    fn document(func: SetFunc, text: &str) -> [Column; 1] {
        let SetFunc::Members(m) = func else {
            panic!("{func:?} gives no members")
        };
        let ty = if m.binary {
            SqlType::JSONB
        } else {
            SqlType::JSON
        };
        let doc = parse(text, ty, &Env::default()).unwrap();
        [Column::from_datums(ty, &[doc]).unwrap()]
    }

    fn columns(func: SetFunc) -> Vec<Column> {
        let own = match func.columns() {
            [] => &[("key", SqlType::TEXT)][..],
            own => own,
        };
        let empty = own.iter().map(|(_, ty)| Column::with_capacity(*ty, 1));
        empty.collect::<Result<_>>().unwrap()
    }

    /// Appends the rows of a call to `out`, `room` at a time.
    fn rows(
        func: SetFunc,
        doc: &[Column],
        out: &mut [Column],
        room: usize,
        env: &Env<'_>,
    ) -> Result<()> {
        let args = Args {
            columns: doc,
            row: 0,
        };
        let mut set = func.start(args, &mut Paths::default(), env)?;
        while !matches!(set, Gen::Done) {
            let before = out[0].len();
            let n = set.fill(args, &Paths::default(), out, room, env, &mut None)?;
            assert!(out.iter().all(|c| c.len() == before + n));
        }
        Ok(())
    }

    fn datums(c: &Column) -> Vec<Datum> {
        (0..c.len()).map(|i| c.datum(i)).collect()
    }

    #[test]
    fn rows_are_the_same_however_many_are_asked_for() {
        for func in FUNCS.map(|oid| SetFunc::by_oid(oid).unwrap()) {
            let docs = match func {
                SetFunc::Members(m) if m.part == Part::Elements => {
                    [r#"[1, null, "a\tb", [2, {}], null]"#, r#"["x"]"#]
                }
                _ => [
                    r#"{"a": 1, "b\n": null, "c": "a\tb", "a": [2, {}]}"#,
                    r#"{"x": 1}"#,
                ],
            };
            let mut whole = columns(func);
            for doc in &docs {
                rows(func, &document(func, doc), &mut whole, 100, &Env::default()).unwrap();
            }
            for room in 1..6 {
                let mut out = columns(func);
                for doc in &docs {
                    rows(func, &document(func, doc), &mut out, room, &Env::default()).unwrap();
                }
                for (a, b) in out.iter().zip(&whole) {
                    assert_eq!(datums(a), datums(b), "{func:?} by {room}");
                }
            }
        }
    }

    #[test]
    fn members_past_the_memory_of_the_query_leave_the_rows_before() {
        let budget = MemoryBudget::new(1 << 20);
        let env = Env {
            budget: Some(&budget),
            ..Env::default()
        };
        for oid in [3969, 3465] {
            let func = SetFunc::by_oid(oid).unwrap();
            let mut out = columns(func);
            rows(func, &document(func, r#"["a", null]"#), &mut out, 9, &env).unwrap();
            let long = format!(r#"["b", "{}"]"#, "x".repeat(2 << 20));
            let e = rows(func, &document(func, &long), &mut out, 9, &env).unwrap_err();
            assert_eq!(e.state, SqlState::OutOfMemory);
            assert_eq!(datums(&out[0]), [Datum::Text("a".into()), Datum::Null]);
            let fits = format!(r#"["{}"]"#, "x".repeat(300 << 10));
            rows(func, &document(func, &fits), &mut out, 9, &env).unwrap();
            assert_eq!(out[0].len(), 3);
            assert!(budget.used() >= 300 << 10);
        }
        assert_eq!(budget.used(), 0);
    }

    #[test]
    fn a_function_takes_its_own_document_alone() {
        let json = [SqlType::JSON];
        let each = SetFunc::by_oid(3958).unwrap();
        assert!(each.takes(&json, &[SqlType::TEXT, SqlType::JSON]));
        assert!(!each.takes(&json, &[SqlType::TEXT, SqlType::TEXT]));
        assert!(!each.takes(&[SqlType::JSONB], &[SqlType::TEXT, SqlType::JSON]));
        let keys = SetFunc::by_oid(3931).unwrap();
        assert!(keys.takes(&[SqlType::JSONB], &[SqlType::TEXT]));
        assert!(!keys.takes(&json, &[SqlType::TEXT]));
    }
}
