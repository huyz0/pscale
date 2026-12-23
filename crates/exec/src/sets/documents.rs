//! The values a path finds in a `jsonb`, as a set.

use super::Args;
use super::matches::rows;
use super::records::Fields;
use crate::batch::{Charge, Column};
use crate::error::Result;
use crate::eval::room::{FREE, Room};
use crate::func::kernel::Out;
use crate::memory::Reservation;
use crate::scalar::eval::Env;
use crate::scalar::jsonpath::Path;
use crate::scalar::jsonpath::run::{Call, Kept, query};
use crate::types::Datum;

/// What a set leaves to the function's next rows: the path, which is mostly
/// the same, and the values with their buffers.
#[derive(Debug, Default)]
pub(crate) struct Paths {
    text: Option<Vec<u8>>,
    path: Path,
    /// The values, each a document, one behind the other.
    data: Vec<u8>,
    ends: Vec<usize>,
    held: (Option<Charge>, Option<Reservation>),
    /// Where in a document a record's columns are.
    pub(super) fields: Fields,
}

impl Paths {
    /// Finds the values for a row, and says how many there are.
    pub(super) fn find(&mut self, args: Args<'_>, zoned: bool, env: &Env<'_>) -> Result<usize> {
        let [doc, text, vars] = [0, 1, 2].map(|i| args.columns[i].values.bytes(args.row));
        if self.text.as_deref() != Some(text) {
            self.text = None;
            self.path.read(text, env.budget)?;
            self.text = Some(text.into());
        }
        self.release();
        self.data.clear();
        self.ends.clear();
        let call = Call {
            doc,
            path: &self.path,
            vars: Some(vars),
            silent: args.get(3) == Datum::Bool(true),
            zoned,
        };
        let data = std::mem::take(&mut self.data);
        let mut out = Out::over(data, Room::new(env.budget));
        let ends = &mut self.ends;
        let beside = query(call, env, &mut Kept::new(env.budget), |values| {
            let beside = out.beside(size_of_val(values))?;
            ends.reserve(values.len());
            for v in values {
                v.write(&mut out)?;
                ends.push(out.len());
            }
            Ok(beside)
        })?;
        let (data, room) = out.parts();
        self.data = data;
        self.held = (room.charge(), beside);
        Ok(self.ends.len())
    }

    /// Forgets values that are all given, and what they are counted as. Small
    /// buffers stay for the next row.
    pub(crate) fn release(&mut self) {
        self.held = (None, None);
        self.fields.release();
        if self.data.capacity() > FREE || self.ends.capacity() * size_of::<usize>() > FREE {
            (self.data, self.ends) = Default::default();
        }
    }

    /// Appends the values from `from` to `to`.
    pub(super) fn fill(
        &self,
        (from, to): (usize, usize),
        out: &mut Column,
        env: &Env<'_>,
    ) -> Result<()> {
        rows(out, env, |give| {
            let mut start = from.checked_sub(1).map_or(0, |last| self.ends[last]);
            for end in &self.ends[from..to] {
                give(&mut |data| {
                    data.extend_from_slice(&self.data[start..*end]);
                    Ok(())
                })?;
                start = *end;
            }
            Ok(to - from)
        })
        .map(|_| ())
    }
}
