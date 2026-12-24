//! What the functions that read texts and queries keep from one row to the next.

use pscale_text::dictionary::Room;
use pscale_text::parser::Watch;
use pscale_text::query::{self, Failed, Query};
use pscale_text::rank;
use pscale_text::search::finds;
use pscale_text::vector::Vector;
use pscale_text::vector::build::Builder;

use super::utf8;
use crate::error::{ExecError, Result};
use crate::func::kernel::{Arg, Out, Tsvector, one};
use crate::memory::Reservation;
use crate::scalar::eval::Env;
use crate::scalar::json::parts::Parts;
use crate::scalar::patterns::go_on;
use crate::scalar::search::{Configuration, error};
use crate::types::jsonb::JsonbRef;
use crate::types::{Datum, TypeKind};

/// The most memory that a row's reading leaves to the next.
const KEPT: usize = 256 << 10;
/// How many parts of a document are read, some in a microsecond, before a question whether to go on.
const TURNS: usize = 1 << 10;

/// Asks for the query whether work may go on, and for the memory it takes.
struct Guard<'e> {
    env: &'e Env<'e>,
    held: Option<Reservation>,
}

impl Watch for Guard<'_> {
    type Stop = ExecError;

    fn hold(&mut self, bytes: usize) -> Result<()> {
        match self.env.budget {
            Some(budget) => self
                .held
                .get_or_insert_with(|| budget.reservation())
                .grow(bytes),
            None => Ok(()),
        }
    }

    fn go_on(&mut self) -> Result<()> {
        go_on(self.env)
    }
}

/// How a text says what to look for.
#[derive(Clone, Copy)]
pub(super) enum Form {
    Operators,
    Words,
    Phrase,
    Web,
}

/// What a function keeps from one row to the next.
pub(super) struct Kit<'e> {
    guard: Guard<'e>,
    /// The session's configuration.
    pub current: Configuration,
    builder: Builder,
    room: Room,
    /// What was read of documents since the last question whether to go on.
    turns: usize,
}

impl<'e> Kit<'e> {
    pub fn new(env: &'e Env<'e>) -> Kit<'e> {
        Kit {
            guard: Guard { env, held: None },
            current: env.style.search,
            builder: Builder::default(),
            room: Room::default(),
            turns: 0,
        }
    }

    /// After a row: gives back what is more than a little.
    pub fn tidy(&mut self) {
        if self.guard.held.as_ref().is_some_and(|h| h.bytes() > KEPT) {
            *self = Kit::new(self.guard.env);
        }
    }

    /// Has `f` write a value that is needed for this row only.
    pub fn apart(
        &mut self,
        kind: TypeKind,
        f: impl FnOnce(&mut Self, &mut Out<'_>) -> Result<()>,
    ) -> Result<Datum> {
        one(kind, self.guard.env.budget, |out| f(self, out))
    }

    fn read(&mut self, by: Configuration, text: &[u8]) -> Result<()> {
        self.builder.read(by, utf8(text)?, &mut self.guard)
    }

    /// Reads a part of a document if it counts. A document may have millions, each too short to ask
    /// for itself whether to go on.
    fn part(&mut self, by: &Result<Configuration>, part: Option<&[u8]>) -> Result<()> {
        self.turns += 1 + part.map_or(0, <[u8]>::len) / 64;
        if self.turns >= TURNS {
            self.turns = 0;
            self.guard.go_on()?;
        }
        match part {
            Some(part) => self.read(by.clone()?, part),
            None => Ok(()),
        }
    }

    /// Writes the vector of what was read.
    fn finish(&mut self, out: &mut Out<'_>) -> Result<()> {
        // It is made of what the builder holds, and shorter.
        let to = out.spare(self.builder.size())?;
        self.builder.finish(to).map(|_| ()).map_err(error)
    }

    pub fn vector(&mut self, by: Configuration, text: &[u8], out: &mut Out<'_>) -> Result<()> {
        self.read(by, text)?;
        self.finish(out)
    }

    /// The vector of parts of a document; a configuration that there is not
    /// is an error only if there is a part.
    pub fn json(
        &mut self,
        by: Result<Configuration>,
        j: &[u8],
        of: Parts,
        out: &mut Out<'_>,
    ) -> Result<()> {
        of.of_json(j, &mut |part| self.part(&by, part))?;
        self.finish(out)
    }

    pub fn jsonb(
        &mut self,
        by: Result<Configuration>,
        j: &[u8],
        of: Parts,
        out: &mut Out<'_>,
    ) -> Result<()> {
        of.of_jsonb(JsonbRef::of(j), &mut |part| self.part(&by, part))?;
        self.finish(out)
    }

    pub fn query(
        &mut self,
        form: Form,
        by: Result<Configuration>,
        text: &[u8],
        out: &mut Out<'_>,
    ) -> Result<()> {
        let _beside = out.beside(crate::scalar::search::READING * text.len())?;
        let (text, to) = (utf8(text)?, out.spare(text.len())?);
        let (room, guard) = (&mut self.room, &mut self.guard);
        let by = match by {
            Ok(by) => Ok(by),
            // One that there is not is an error only once it is looked at.
            Err(_) if text.is_empty() => Ok(Configuration::Simple),
            Err(e) if matches!(form, Form::Words | Form::Phrase) => Err(e),
            Err(e) => {
                let mut words = Vec::new();
                let simple = Configuration::Simple;
                let read = query::read_plain(simple, text, false, room, &mut *guard, &mut words);
                match read {
                    Ok(_) if Query::new(&words).is_empty() => Ok(simple),
                    _ => Err(e),
                }
            }
        }?;
        match form {
            Form::Operators => query::read_with(by, text, room, guard, to),
            Form::Words => query::read_plain(by, text, false, room, guard, to),
            Form::Phrase => query::read_plain(by, text, true, room, guard, to),
            Form::Web => query::read_web(by, text, room, guard, to),
        }
        .map(|_| ())
        .map_err(|e| match e {
            Failed::Refused(refused) => error(refused),
            Failed::Stopped(e) => e,
        })
    }

    #[inline]
    pub fn finds(&mut self, v: &[u8], q: &[u8]) -> Result<u8> {
        finds(Vector::new(v), Query::new(q), &mut self.guard).map(u8::from)
    }

    pub fn text_finds(&mut self, text: &[u8], q: &[u8]) -> Result<u8> {
        let v = self.apart(TypeKind::Tsvector, |kit, out| {
            kit.vector(kit.current, text, out)
        })?;
        self.finds(Tsvector::of(&v), q)
    }

    pub fn rank(&mut self, weights: [f32; 4], v: &[u8], q: &[u8], by: i32) -> Result<f32> {
        rank::rank(weights, Vector::new(v), Query::new(q), by, &mut self.guard)
    }

    pub fn rank_covers(&mut self, weights: [f32; 4], v: &[u8], q: &[u8], by: i32) -> Result<f32> {
        rank::rank_covers(weights, Vector::new(v), Query::new(q), by, &mut self.guard)
    }
}
