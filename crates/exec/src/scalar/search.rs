//! `tsvector` and `tsquery` as values: what `pscale-text` does, over their
//! bytes and with the executor's errors.

use std::cmp::Ordering;

use pscale_text::Refused;
use pscale_text::parser::Unwatched;
use pscale_text::query;
use pscale_text::vector;

use crate::error::{ExecError, SqlState};
use crate::memory::{MemoryBudget, Reservation};
use crate::types::{Datum, TypeKind};

pub use pscale_text::dictionary::{Configuration, Dictionary};
pub use pscale_text::query::Query;
pub use pscale_text::stem::Language;
pub use pscale_text::vector::Vector;

/// The least that is reserved for each byte of a text while it is read.
pub(crate) const READING: usize = 48;

/// Reserves what is needed beside to read a text or a message of so many bytes.
pub fn reading(
    budget: Option<&MemoryBudget>,
    bytes: usize,
) -> Result<Option<Reservation>, ExecError> {
    let Some(mut held) = budget.map(MemoryBudget::reservation) else {
        return Ok(None);
    };
    held.grow(READING.saturating_mul(bytes))?;
    Ok(Some(held))
}

/// The most bytes that a value's text has for each of its own.
pub const TEXT: usize = 4;

/// Whether it is one of the two.
pub const fn is(kind: TypeKind) -> bool {
    matches!(kind, TypeKind::Tsvector | TypeKind::Tsquery)
}

/// The error for a value that cannot be.
pub fn error(refused: Refused) -> ExecError {
    let state = match refused.state {
        "42601" => SqlState::SyntaxError,
        "54000" => SqlState::ProgramLimitExceeded,
        "54001" => SqlState::StatementTooComplex,
        "22023" => SqlState::InvalidParameterValue,
        "22021" => SqlState::CharacterNotInRepertoire,
        "XX000" => SqlState::InternalError,
        code => SqlState::Source(code),
    };
    let e = ExecError::new(state, refused.message);
    match state {
        SqlState::StatementTooComplex => e.with_hint(crate::error::STACK_HINT),
        _ => e,
    }
}

/// Appends the value of this kind that `text` says.
pub fn read(kind: TypeKind, text: &str, out: &mut Vec<u8>) -> Result<(), ExecError> {
    match kind {
        TypeKind::Tsvector => vector::read(text, out),
        _ => query::read(text, out).map(|_| ()),
    }
    .map_err(error)
}

/// Appends the text of a value.
pub fn print(kind: TypeKind, b: &[u8], out: &mut Vec<u8>) {
    match kind {
        TypeKind::Tsvector => vector::print(Vector::new(b), out),
        _ => query::print(Query::new(b), out),
    }
}

/// The same for a string.
pub(crate) fn write(kind: TypeKind, b: &[u8], out: &mut String) {
    let mut text = Vec::new();
    print(kind, b, &mut text);
    // Whole characters, unless the value was damaged.
    out.push_str(&String::from_utf8_lossy(&text));
}

/// Appends what `tsvectorsend` or `tsquerysend` gives.
pub fn send(kind: TypeKind, b: &[u8], out: &mut Vec<u8>) {
    match kind {
        TypeKind::Tsvector => vector::send(Vector::new(b), out),
        _ => query::send(Query::new(b), out),
    }
}

/// Appends the value of this kind that a client sent, and gives how many
/// bytes there are after it.
pub fn receive(kind: TypeKind, b: &[u8], out: &mut Vec<u8>) -> Result<usize, ExecError> {
    let mut message = pscale_text::Message::new(b);
    match kind {
        TypeKind::Tsvector => vector::receive(&mut message, out),
        _ => query::receive(&mut message, out),
    }
    .map_err(error)?;
    Ok(message.rest().len())
}

/// The vector that `to_tsvector` makes of a text or a document (`kind`, `value`) under the configuration `config`.
pub fn vector_of(config: Configuration, kind: TypeKind, value: &[u8]) -> Result<Datum, ExecError> {
    crate::func::search::vector_of(config, kind, value)
}

/// `vector @@ query`, for values that are short.
pub fn finds(vector: Vector<'_>, query: Query<'_>) -> bool {
    pscale_text::search::finds(vector, query, Unwatched).unwrap_or_else(|never| match never {})
}

/// Whether stored bytes are a value of this kind.
pub(crate) fn is_whole(kind: TypeKind, b: &[u8]) -> bool {
    match kind {
        TypeKind::Tsvector => Vector::checked(b).is_some(),
        _ => Query::checked(b).is_some(),
    }
}

/// Postgres's order. Vectors are equal only if their bytes are; of queries
/// the weights and stars do not count.
#[inline]
pub(crate) fn compare(kind: TypeKind, a: &[u8], b: &[u8]) -> Ordering {
    match kind {
        TypeKind::Tsvector => Vector::new(a).compare(Vector::new(b)),
        _ => query::compare(Query::new(a), Query::new(b)),
    }
}

/// Whether [`compare`] finds them equal.
#[inline]
pub(crate) fn equal(kind: TypeKind, a: &[u8], b: &[u8]) -> bool {
    a == b || kind == TypeKind::Tsquery && compare(kind, a, b).is_eq()
}

/// The number that Postgres gives `simple`.
const SIMPLE: u32 = 3748;
/// And its dictionary.
const SIMPLE_DICTIONARY: i64 = 3765;
/// Those of the languages start here, and every other one is a dictionary's.
const LANGUAGES: u32 = 12_356;

/// A configuration's number.
pub fn config_oid(config: Configuration) -> u32 {
    let at = Configuration::all().skip(1).position(|c| c == config);
    at.map_or(SIMPLE, |at| LANGUAGES + 2 * at as u32)
}

/// A dictionary's number.
pub(crate) fn dictionary_oid(dictionary: Dictionary) -> u32 {
    match dictionary {
        Dictionary::Simple => SIMPLE_DICTIONARY as u32,
        // Before that of the configuration.
        Dictionary::Stem(language) => config_oid(Configuration::Of(language)) - 1,
    }
}

/// The dictionary of a number.
pub(crate) fn dictionary(oid: i64) -> Result<Dictionary, ExecError> {
    let word = pscale_text::parser::Kind::Word;
    // Each configuration's own is before it.
    let mut all = Configuration::all().skip(1);
    let of = all.find(|c| i64::from(config_oid(*c)) == oid + 1);
    let own = of.and_then(|of| of.dictionary(word));
    let simple = (oid == SIMPLE_DICTIONARY).then_some(Dictionary::Simple);
    own.or(simple).ok_or_else(|| {
        let message = format!("cache lookup failed for text search dictionary {oid}");
        ExecError::new(SqlState::InternalError, message)
    })
}

/// The configuration of a number.
pub fn config(oid: i64) -> Result<Configuration, ExecError> {
    let mut all = Configuration::all();
    let found = all.find(|c| i64::from(config_oid(*c)) == oid);
    found.ok_or_else(|| {
        let message = format!("cache lookup failed for text search configuration {oid}");
        ExecError::new(SqlState::InternalError, message)
    })
}
