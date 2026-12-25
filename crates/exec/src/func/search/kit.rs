//! What the functions that read texts and queries keep from one row to the next.

use std::cell::Cell;

use pscale_text::dictionary::Room;
use pscale_text::headline::{Headliner, Options};
use pscale_text::parser::Watch;
use pscale_text::query::{self, Failed, Query};
use pscale_text::rank;
use pscale_text::search::finds;
use pscale_text::vector::Vector;
use pscale_text::vector::build;

use super::ranked::Ranked;
use super::utf8;
use crate::error::{ExecError, Result};
use crate::func::kernel::{Arg, Out, Tsvector, one};
use crate::memory::{MemoryBudget, Reservation};
use crate::scalar::eval::Env;
use crate::scalar::json::change_strings;
use crate::scalar::json::parts::Parts;
use crate::scalar::json::print_string;
use crate::scalar::patterns::go_on;
use crate::scalar::search::{Configuration, error};
use crate::scalar::text::parse_int;
use crate::types::jsonb::{Builder, Item, JsonbRef, Shape, Tag, Token, Walk};
use crate::types::{Datum, TypeKind};

/// The most memory that a row's reading leaves to the next.
const KEPT: usize = 256 << 10;
/// How many parts of a document are read, some in a microsecond, before a question whether to go on.
const TURNS: usize = 1 << 10;

/// Asks for the query whether work may go on, and for the memory it takes.
pub(crate) struct Guard<'e> {
    env: &'e Env<'e>,
    held: Option<Reservation>,
}

impl<'e> Guard<'e> {
    pub(crate) fn new(env: &'e Env<'e>) -> Self {
        Guard { env, held: None }
    }

    fn bytes(&self) -> usize {
        self.held.as_ref().map_or(0, Reservation::bytes)
    }

    fn shrink(&mut self, bytes: usize) -> Result<()> {
        match &mut self.held {
            Some(held) if held.bytes() > bytes => held.resize(bytes),
            _ => Ok(()),
        }
    }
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

fn failed(e: Failed<ExecError>) -> ExecError {
    match e {
        Failed::Refused(refused) => error(refused),
        Failed::Stopped(e) => e,
    }
}

/// How a headline is to look, as an argument says it. That there is no such option is an error only
/// once there is a string.
struct Wanted {
    text: Option<Box<[u8]>>,
    options: Result<Options>,
}

impl Wanted {
    fn options(&self) -> Result<&Options> {
        self.options.as_ref().map_err(Clone::clone)
    }
}

/// The vector that `to_tsvector` makes under `config` of a value of this kind.
pub(crate) fn vector_of(config: Configuration, kind: TypeKind, value: &[u8]) -> Result<Datum> {
    // An index asks row by row.
    thread_local!(static SPARE: Cell<build::Builder> = Cell::default());
    let env = Env::default();
    let mut kit = Kit {
        builder: SPARE.take(),
        ..Kit::new(&env)
    };
    let made = kit.apart(TypeKind::Tsvector, |kit, out| match kind {
        TypeKind::Json => kit.json(Ok(config), value, Parts::STRINGS, out),
        TypeKind::Jsonb => kit.jsonb(Ok(config), value, Parts::STRINGS, out),
        _ => kit.vector(config, value, out),
    });
    // One that failed may be half full.
    if made.is_ok() {
        SPARE.set(kit.builder);
    }
    made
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
    builder: build::Builder,
    room: Room,
    headliner: Headliner,
    wanted: Option<Wanted>,
    /// What texts were ranked by.
    pub(super) ranked: Option<Box<Ranked>>,
    /// What was read of documents since the last question whether to go on.
    turns: usize,
}

impl<'e> Kit<'e> {
    pub fn new(env: &'e Env<'e>) -> Kit<'e> {
        Kit {
            guard: Guard::new(env),
            current: env.style.search,
            builder: build::Builder::default(),
            room: Room::default(),
            headliner: Headliner::default(),
            wanted: None,
            ranked: None,
            turns: 0,
        }
    }

    pub(super) fn watch(&mut self) -> &mut Guard<'e> {
        &mut self.guard
    }

    pub(super) fn budget(&self) -> Option<&'e MemoryBudget> {
        self.guard.env.budget
    }

    /// After a row: gives back what is more than a little.
    pub fn tidy(&mut self) {
        if self.guard.bytes() > KEPT {
            let mut ranked = self.ranked.take();
            ranked.iter_mut().for_each(|r| r.tidy());
            *self = Kit {
                ranked,
                ..Kit::new(self.guard.env)
            };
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

    /// Counts a part of a document of so many bytes. A document may have millions, each too short to ask
    /// for itself whether to go on.
    fn turn(&mut self, bytes: usize) -> Result<()> {
        self.turns += 1 + bytes / 64;
        if self.turns < TURNS {
            return Ok(());
        }
        self.turns = 0;
        self.guard.go_on()
    }

    /// Reads a part of a document if it counts.
    fn part(&mut self, by: &Result<Configuration>, part: Option<&[u8]>) -> Result<()> {
        self.turn(part.map_or(0, <[u8]>::len))?;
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
        .map_err(failed)
    }

    pub fn rewrite(&mut self, q: &[u8], old: &[u8], new: &[u8], out: &mut Out<'_>) -> Result<()> {
        let [q, old, new] = [q, old, new].map(Query::new);
        let (guard, to) = (&mut self.guard, out.buffer());
        query::rewrite(q, old, new, guard, to).map_err(failed)
    }

    /// How headlines are to look, which mostly is as for the last row.
    fn wanted(&mut self, text: Option<&[u8]>) -> Result<Wanted> {
        if let Some(wanted) = self.wanted.take_if(|w| w.text.as_deref() == text) {
            return Ok(wanted);
        }
        let options = match text {
            Some(text) => {
                let number = |text: &str| parse_int(text, TypeKind::Int4).map(|n| n as i32);
                Options::read(utf8(text)?, number, error, &mut self.guard).map_err(failed)?
            }
            None => Ok(Options::default()),
        };
        Ok(Wanted {
            // A long one is read again.
            text: text.filter(|text| text.len() <= TURNS).map(Into::into),
            options,
        })
    }

    /// Leaves that to the next row.
    fn keep(&mut self, wanted: Wanted, text: Option<&[u8]>) {
        self.wanted = Some(wanted).filter(|w| w.text.as_deref() == text);
    }

    /// Appends the headline of a text, or of the next string of a document.
    fn choose(
        &mut self,
        by: Configuration,
        text: &[u8],
        q: &[u8],
        options: &Options,
        out: &mut Out<'_>,
    ) -> Result<()> {
        let text = utf8(text)?;
        let before = self.guard.bytes() - self.headliner.kept().min(self.guard.bytes());
        let guard = &mut self.guard;
        self.headliner
            .choose(by, text, Query::new(q), options, guard)?;
        // What this one took beside, the next one may.
        self.guard.shrink(before + self.headliner.kept())?;
        let to = out.spare(self.headliner.size(options))?;
        self.headliner.write(text, options, to);
        Ok(())
    }

    pub fn headline(
        &mut self,
        by: Configuration,
        text: &[u8],
        q: &[u8],
        options: Option<&[u8]>,
        out: &mut Out<'_>,
    ) -> Result<()> {
        self.headliner.start();
        let wanted = self.wanted(options)?;
        self.choose(by, text, q, wanted.options()?, out)?;
        self.keep(wanted, options);
        Ok(())
    }

    /// The document with the headline of each string but the keys.
    pub fn headline_json(
        &mut self,
        by: Configuration,
        j: &[u8],
        q: &[u8],
        options: Option<&[u8]>,
        out: &mut Out<'_>,
    ) -> Result<()> {
        self.headliner.start();
        let wanted = self.wanted(options)?;
        let mut one = Out::new(self.guard.env.budget);
        let change = |s: &[u8], out: &mut Out<'_>| {
            self.turn(s.len() + q.len())?;
            one.clear();
            self.choose(by, s, q, wanted.options()?, &mut one)?;
            print_string(one.written(), out)
        };
        change_strings(j, change, out)?;
        self.keep(wanted, options);
        Ok(())
    }

    pub fn headline_jsonb(
        &mut self,
        by: Configuration,
        j: &[u8],
        q: &[u8],
        options: Option<&[u8]>,
        out: &mut Out<'_>,
    ) -> Result<()> {
        self.headliner.start();
        let wanted = self.wanted(options)?;
        let mut one = Out::new(self.guard.env.budget);
        let mut builder = Builder::new(self.guard.env.budget);
        for token in Walk::new(JsonbRef::of(j)) {
            self.turn(0)?;
            match token {
                Token::Begin(Shape::Scalar, _) | Token::End(Shape::Scalar) => {}
                Token::Begin(shape, _) => builder.begin(shape)?,
                Token::End(_) => builder.end(),
                Token::Key(key) => builder.item(Item::string(key))?,
                Token::Scalar(item) if item.tag == Tag::String => {
                    self.turn(item.bytes.len() + q.len())?;
                    one.clear();
                    self.choose(by, item.bytes, q, wanted.options()?, &mut one)?;
                    builder.copy(Item::string(one.written()))?;
                }
                Token::Scalar(item) => builder.item(item)?,
            }
        }
        self.keep(wanted, options);
        builder.finish(out)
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
