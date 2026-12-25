//! `ts_parse`, `ts_token_type`, `ts_debug` and `unnest` of a `tsvector`
//! (`wparser.c` and `tsvector_op.c`).

use pscale_text::parser::{self, Kind, Parser};
use pscale_text::vector::Vector;

use super::members::Strings;
use super::{Args, valid};
use crate::batch::{Column, Values};
use crate::error::{ExecError, Result, SqlState};
use crate::func::kernel::Out;
use crate::func::search::{Guard, texts as texts_of, utf8};
use crate::memory::Reservation;
use crate::scalar::eval::Env;
use crate::scalar::regs::DEFAULT_PARSER;
use crate::scalar::search::{Configuration, config, dictionary_oid};
use crate::types::array::{ArrayWriter, Dim};
use crate::types::{Datum, SqlType, TypeKind};

/// A function that shows how texts are searched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Search {
    /// `ts_parse`: the tokens of a text.
    Tokens,
    /// `ts_token_type`: the kinds of tokens there are.
    Kinds,
    /// `ts_debug`: the tokens, and what a configuration makes of them.
    Debug,
    /// `unnest`: the lexemes of a vector.
    Lexemes,
}

const fn array(kind: TypeKind) -> SqlType {
    match kind.array() {
        Some(array) => SqlType::of(array),
        None => panic!("no array of it"),
    }
}

static TOKENS: [(&str, SqlType); 2] = [("tokid", SqlType::INT4), ("token", SqlType::TEXT)];

static KINDS: [(&str, SqlType); 3] = [
    ("tokid", SqlType::INT4),
    ("alias", SqlType::TEXT),
    ("description", SqlType::TEXT),
];

static DEBUG: [(&str, SqlType); 6] = [
    ("alias", SqlType::TEXT),
    ("description", SqlType::TEXT),
    ("token", SqlType::TEXT),
    ("dictionaries", array(TypeKind::Regdictionary)),
    ("dictionary", SqlType::of(TypeKind::Regdictionary)),
    ("lexemes", array(TypeKind::Text)),
];

static LEXEMES: [(&str, SqlType); 3] = [
    ("lexeme", SqlType::TEXT),
    ("positions", array(TypeKind::Int2)),
    ("weights", array(TypeKind::Text)),
];

/// A token, as a part of the text.
#[derive(Debug)]
struct Piece {
    kind: Kind,
    from: u32,
    to: u32,
}

/// The tokens of a text, of which so many are given.
#[derive(Debug)]
pub(crate) struct Tokens {
    all: Vec<Piece>,
    at: usize,
    /// For the memory they take.
    _held: Option<Reservation>,
}

impl Tokens {
    fn next(&mut self, room: usize) -> &[Piece] {
        let from = self.at;
        self.at = self.all.len().min(from + room);
        &self.all[from..self.at]
    }
}

/// What is left to give.
#[derive(Debug)]
pub(crate) enum Rest {
    Tokens(Tokens),
    /// The same as a configuration reads them.
    Debug(Configuration, Tokens),
    Kinds(usize),
    Lexemes(usize),
}

impl Search {
    pub(super) fn by_oid(oid: u32) -> Option<Search> {
        Some(match oid {
            3715 | 3716 => Search::Tokens,
            3713 | 3714 => Search::Kinds,
            6183 | 6184 => Search::Debug,
            3322 => Search::Lexemes,
            _ => return None,
        })
    }

    pub(super) fn columns(self) -> &'static [(&'static str, SqlType)] {
        match self {
            Search::Tokens => &TOKENS,
            Search::Kinds => &KINDS,
            Search::Debug => &DEBUG,
            Search::Lexemes => &LEXEMES,
        }
    }

    pub(super) fn takes(self, args: &[TypeKind]) -> bool {
        let text = |k: &TypeKind| k.is_string() && *k != TypeKind::Bpchar;
        let parser = |k: &TypeKind| *k == TypeKind::Oid || text(k);
        match (self, args) {
            (Search::Tokens, [by, of]) => parser(by) && text(of),
            (Search::Kinds, [by]) => parser(by),
            (Search::Debug, [by, of]) => *by == TypeKind::Regconfig && text(of),
            (Search::Debug, [of]) => text(of),
            (Search::Lexemes, [of]) => *of == TypeKind::Tsvector,
            _ => false,
        }
    }

    /// `None` if there are no rows.
    pub(super) fn start(self, args: Args<'_>, env: &Env<'_>) -> Result<Option<Rest>> {
        Ok(Some(match self {
            Search::Tokens => {
                find_parser(args, env)?;
                Rest::Tokens(tokens(args, env)?)
            }
            Search::Kinds => {
                find_parser(args, env)?;
                Rest::Kinds(0)
            }
            Search::Debug => {
                let by = match args.columns {
                    [_] => env.style.search,
                    // Of a configuration that there is not Postgres finds no parser.
                    _ => match config(number(args)) {
                        Ok(by) => by,
                        Err(_) => return Ok(None),
                    },
                };
                Rest::Debug(by, tokens(args, env)?)
            }
            Search::Lexemes => Rest::Lexemes(0),
        }))
    }
}

/// The first argument, one of the numbers of objects.
fn number(args: Args<'_>) -> i64 {
    match &args.columns[0].values {
        Values::I64(v) => v[args.row],
        _ => unreachable!("numbers of objects are not stored so"),
    }
}

/// Checks that the first argument is the number or the name of the parser.
fn find_parser(args: Args<'_>, env: &Env<'_>) -> Result<()> {
    let by = &args.columns[0];
    if by.ty.kind != TypeKind::Oid {
        let name = utf8(by.values.bytes(args.row))?;
        return env.style.names.parser(name).map(|_| ());
    }
    let oid = number(args);
    if oid == i64::from(DEFAULT_PARSER) {
        return Ok(());
    }
    let message = format!("cache lookup failed for text search parser {oid}");
    Err(ExecError::new(SqlState::InternalError, message))
}

/// Finds the tokens of the last argument. A parser looks back at what it read, so all are found
/// at once, as Postgres does.
fn tokens(args: Args<'_>, env: &Env<'_>) -> Result<Tokens> {
    let text = utf8(args.columns[args.columns.len() - 1].values.bytes(args.row))?;
    let mut held = env.budget.map(|budget| budget.reservation());
    let mut all: Vec<Piece> = Vec::new();
    for token in Parser::with(text, parser::Room::default(), Guard::new(env)) {
        let token = token?;
        if all.len() == all.capacity() {
            let more = all.len().max(64);
            if let Some(held) = &mut held {
                held.grow(more * size_of::<Piece>())?;
            }
            all.reserve_exact(more);
        }
        // A token is a part of the text, whose length fits.
        let from = token.text.as_ptr() as usize - text.as_ptr() as usize;
        all.push(Piece {
            kind: token.kind,
            from: from as u32,
            to: (from + token.text.len()) as u32,
        });
    }
    Ok(Tokens {
        all,
        at: 0,
        _held: held,
    })
}

/// Writes an array of so many elements.
fn write<const N: usize>(
    element: TypeKind,
    items: impl Iterator<Item = [u8; N]>,
    out: &mut Out<'_>,
) -> Result<()> {
    let mut writer = ArrayWriter::new(element, out.budget());
    let to = out.buffer();
    writer.start(to);
    for item in items {
        writer.push(Some(&item), to)?;
    }
    let len = writer.len() as i32;
    let dims = (len > 0).then_some(Dim { len, lower: 1 });
    writer.finish(dims.as_slice(), to);
    Ok(())
}

/// Columns of strings that rows are written to, all or none.
fn strings<'c, 'b, const N: usize>(
    columns: [&'c mut Column; N],
    env: &Env<'b>,
    f: impl FnOnce(&mut [Strings<'c, 'b>; N]) -> Result<()>,
) -> Result<()> {
    let mut all = columns.map(|c| Strings::of(c, env));
    let done = f(&mut all);
    all.into_iter().for_each(|s| s.close(done.is_ok()));
    done
}

impl Rest {
    /// Appends up to `room` rows, and says how many.
    pub(super) fn fill(
        &mut self,
        args: Args<'_>,
        out: &mut [Column],
        room: usize,
        env: &Env<'_>,
    ) -> Result<usize> {
        let last = &args.columns[args.columns.len() - 1].values;
        match (self, out) {
            (Rest::Tokens(tokens), [numbers, texts]) => {
                let text = last.bytes(args.row);
                let next = tokens.next(room);
                strings([texts], env, |[texts]| {
                    next.iter().try_for_each(|p| {
                        texts.row(|out| {
                            out.put(&text[p.from as usize..p.to as usize])
                                .map(|()| true)
                        })
                    })
                })?;
                push_numbers(numbers, next.iter().map(|p| p.kind));
                Ok(next.len())
            }
            (Rest::Kinds(at), [numbers, aliases, descriptions]) => {
                let next: Vec<Kind> = Kind::all().skip(*at).take(room).collect();
                strings([aliases, descriptions], env, |[aliases, descriptions]| {
                    next.iter().try_for_each(|kind| {
                        aliases.row(|out| out.put(kind.alias().as_bytes()).map(|()| true))?;
                        descriptions
                            .row(|out| out.put(kind.description().as_bytes()).map(|()| true))
                    })
                })?;
                push_numbers(numbers, next.iter().copied());
                *at += next.len();
                Ok(next.len())
            }
            (Rest::Debug(by, tokens), out) => {
                let next = tokens.next(room);
                debug(*by, utf8(last.bytes(args.row))?, next, out, env)?;
                Ok(next.len())
            }
            (Rest::Lexemes(at), [lexemes, positions, weights]) => {
                let vector = Vector::new(last.bytes(args.row));
                let to = vector.len().min(*at + room);
                strings(
                    [lexemes, positions, weights],
                    env,
                    |[lexemes, positions, weights]| {
                        (*at..to).try_for_each(|i| {
                            lexemes.row(|out| out.put(vector.lexeme(i)).map(|()| true))?;
                            let places = vector.places(i);
                            let some = !places.is_empty();
                            positions.row(|out| {
                                let all = places.iter().map(|p| p.at().to_le_bytes());
                                some.then(|| write(TypeKind::Int2, all, out)).transpose()?;
                                Ok(some)
                            })?;
                            weights.row(|out| {
                                let all = places.iter().map(|p| [p.weight().letter()]);
                                some.then(|| write(TypeKind::Text, all, out)).transpose()?;
                                Ok(some)
                            })
                        })
                    },
                )?;
                Ok(to - std::mem::replace(at, to))
            }
            (rest, out) => unreachable!("{rest:?} does not give {} columns", out.len()),
        }
    }
}

fn push_numbers(out: &mut Column, kinds: impl Iterator<Item = Kind>) {
    let Values::I32(numbers) = &mut out.values else {
        unreachable!("{} is not stored so", out.ty)
    };
    numbers.extend(kinds.map(|kind| kind as i32));
    valid(out);
}

/// Appends what `by` makes of some tokens of `text`.
fn debug(
    by: Configuration,
    text: &str,
    tokens: &[Piece],
    out: &mut [Column],
    env: &Env<'_>,
) -> Result<()> {
    let [aliases, descriptions, texts, all, chosen, lexemes] = out else {
        unreachable!("ts_debug does not give {} columns", out.len())
    };
    let columns = [aliases, descriptions, texts, all, lexemes];
    // What a dictionary makes of a token is no longer than it, but for a little.
    let most = tokens.iter().map(|p| p.to - p.from).max();
    let mut held = env.budget.map(|budget| budget.reservation());
    if let Some(held) = &mut held {
        held.grow(most.unwrap_or(0) as usize)?;
    }
    let mut word = Vec::new();
    strings(
        columns,
        env,
        |[aliases, descriptions, texts, all, lexemes]| {
            tokens.iter().try_for_each(|p| {
                let token = &text[p.from as usize..p.to as usize];
                let dictionary = by.dictionary(p.kind);
                aliases.row(|out| out.put(p.kind.alias().as_bytes()).map(|()| true))?;
                descriptions.row(|out| out.put(p.kind.description().as_bytes()).map(|()| true))?;
                texts.row(|out| out.put(token.as_bytes()).map(|()| true))?;
                all.row(|out| {
                    let oids = dictionary
                        .into_iter()
                        .map(|d| dictionary_oid(d).to_le_bytes());
                    write(TypeKind::Regdictionary, oids, out).map(|()| true)
                })?;
                lexemes.row(|out| match dictionary {
                    None => Ok(false),
                    Some(dictionary) => {
                        out.spare(token.len())?;
                        let lexeme = dictionary.lexeme(token, &mut word);
                        texts_of(lexeme.into_iter(), out).map(|()| true)
                    }
                })
            })
        },
    )?;
    for p in tokens {
        chosen.push(&match by.dictionary(p.kind) {
            Some(d) => Datum::Word(TypeKind::Regdictionary, dictionary_oid(d).into()),
            None => Datum::Null,
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{Gen, Paths, SetFunc};
    use super::*;
    use crate::interrupt::{Interrupt, Reason};
    use crate::memory::MemoryBudget;
    use crate::scalar::eval::Patterns;
    use std::sync::Arc;

    /// Every row of `func` over one row of arguments, `room` at a time.
    fn all(func: Search, args: &[Datum], room: usize, env: &Env<'_>) -> Result<Vec<Vec<Datum>>> {
        let of = |d: &Datum| match d {
            Datum::Word(kind, _) | Datum::Packed(kind, _) => SqlType::of(*kind),
            _ => SqlType::TEXT,
        };
        let columns: Result<Vec<_>> = args
            .iter()
            .map(|a| Column::from_datums(of(a), std::slice::from_ref(a)))
            .collect();
        let columns = columns?;
        let args = Args {
            columns: &columns,
            row: 0,
        };
        let out = func.columns().iter().map(|c| Column::with_capacity(c.1, 1));
        let mut out = out.collect::<Result<Vec<_>>>()?;
        let mut set = SetFunc::Search(func).start(args, &mut Paths::default(), env)?;
        while !matches!(set, Gen::Done) {
            let before = out[0].len();
            let n = set.fill(args, &mut Paths::default(), &mut out, room, env, &mut None)?;
            assert!(n <= room, "{n} rows where {room} were asked for");
            assert!(out.iter().all(|c| c.len() == before + n));
        }
        let row = |i| out.iter().map(|c| c.datum(i)).collect();
        Ok((0..out[0].len()).map(row).collect())
    }

    fn text(s: &str) -> Datum {
        Datum::Text(s.into())
    }

    #[test]
    fn rows_are_the_same_however_many_are_asked_for() {
        let mut vector = Vec::new();
        crate::scalar::search::read(TypeKind::Tsvector, "a:1A,2 b 'c d':3", &mut vector).unwrap();
        let vector = Datum::Packed(TypeKind::Tsvector, vector.into());
        let words = text("The cat-dogs of http://a.example/b?c <i> 1.5");
        let default = text("default");
        for (func, args, rows) in [
            (Search::Tokens, vec![default.clone(), words.clone()], 17),
            (Search::Kinds, vec![default], 23),
            (Search::Debug, vec![words], 17),
            (Search::Lexemes, vec![vector], 3),
        ] {
            let whole = all(func, &args, 100, &Env::default()).unwrap();
            assert_eq!(whole.len(), rows, "{func:?}");
            for room in [1, 2, 3, 8, rows] {
                assert_eq!(all(func, &args, room, &Env::default()).unwrap(), whole);
            }
        }
    }

    #[test]
    fn tokens_count_against_the_query() {
        let budget = MemoryBudget::new(1 << 20);
        let env = Env {
            budget: Some(&budget),
            ..Env::default()
        };
        // Two tokens in two bytes, and each has a place.
        let long = "a ".repeat(100_000);
        let args = |n| [text("default"), text(&long[..n])];
        let e = all(Search::Tokens, &args(200_000), 10, &env).unwrap_err();
        assert_eq!((e.state.code(), budget.used()), ("53200", 0));
        assert_eq!(
            all(Search::Tokens, &args(2_000), 10, &env).unwrap().len(),
            2_000
        );
        assert_eq!(budget.used(), 0);
    }

    #[test]
    fn a_long_token_counts_in_every_buffer() {
        let args = [text(&"w".repeat(1 << 20))];
        // The columns alone take less than the first.
        for (bytes, is_enough) in [(15 << 18, false), (1 << 23, true)] {
            let budget = MemoryBudget::new(bytes);
            let env = Env {
                budget: Some(&budget),
                ..Env::default()
            };
            assert_eq!(all(Search::Debug, &args, 10, &env).is_ok(), is_enough);
        }
    }

    #[test]
    fn a_long_text_can_be_stopped() {
        let interrupt = Arc::new(Interrupt::new());
        interrupt.set(Reason::Timeout);
        let patterns = Patterns::new(Some(interrupt));
        let env = Env {
            patterns: Some(&patterns),
            ..Env::default()
        };
        let args = [text("default"), text(&"a ".repeat(200_000))];
        let e = all(Search::Tokens, &args, 10, &env).unwrap_err();
        assert_eq!(e, Reason::Timeout.error());
    }
}
