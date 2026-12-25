//! What a manifest says of one search index: all that it takes to read the index's rows.

mod included;
mod lexemes;
mod ranked;
mod vectors;

use std::error::Error;
use std::sync::Arc;

use pscale_catalog::key;
use pscale_exec::plan::TableRef;
use pscale_exec::row::Place;
use pscale_search::service::Read;
use pscale_search::{Meaning, Meanings};
use pscale_sql::search::{Holds, SearchIndex};
use pscale_store::KeyRange;

pub(crate) use included::{Included, weight};
pub(crate) use lexemes::Lexemes;
pub(crate) use ranked::Texts;
pub(crate) use vectors::Vectors;

/// Why a row cannot be read.
type Unread = Box<dyn Error + Send + Sync>;

/// Set in the first byte where an `ALTER TABLE` left something to say: after the table come the number that
/// its rows are stored under, in four bytes, and what rows that lack the column have in it, after its length in
/// four bytes. It is empty for null, which has no place in an index, like an empty text.
const ALTERED: u8 = 0x80;

/// Set in the first byte where columns are included. What there is to say of them comes next.
const INCLUDES: u8 = 0x40;

/// The rows of `table` of the database `db`, which are stored under `heap`.
pub(crate) fn rows_of(db: u64, (table, heap): (u32, u32)) -> KeyRange {
    let of = |index| {
        let mut key = Vec::with_capacity(key::PREFIX);
        key::begin(&mut key, db, table, index);
        key
    };
    // The key of a prefix alone is no row (`key::all`).
    let mut start = of(heap);
    start.push(0);
    KeyRange {
        start,
        end: Some(of(heap.saturating_add(1))),
    }
}

/// The longest value for rows that lack a column that is said here. All indexes of a bucket share what they
/// may say, so one over a longer default is not made, and statements scan.
const LONGEST: usize = 4 << 10;

/// The way to the column `at` of `table`.
fn place(table: &TableRef, at: usize) -> Option<Place> {
    let place = Place::after(table.columns.get(..at)?.iter().map(|c| c.ty.kind));
    let lacked = match &table.short {
        Some(short) => short.lacked(at).ok()?,
        None => None,
    };
    Some(place.lacking(lacked))
}

/// What there is to say of `index` of `table`; none if it is over what `CREATE INDEX` refuses,
/// or if that is too long. After what is
/// indexed come the table in four bytes and the way to the column. The method and its parameters are not
/// there, since no index is other for them.
pub(super) fn write(table: &TableRef, index: &SearchIndex) -> Option<Arc<[u8]>> {
    let beside = Included::of(table, index.included())?;
    let all = |form: u8, kind: &[u8], place: &Place| {
        let lacked = place.lacked().unwrap_or_default();
        if lacked.len() > LONGEST {
            return None;
        }
        let is_altered = table.heap != 0 || !lacked.is_empty();
        let altered = if is_altered { ALTERED } else { 0 };
        let includes = if beside.is_empty() { 0 } else { INCLUDES };
        let mut out = vec![form | altered | includes];
        if !beside.is_empty() {
            beside.write(&mut out);
        }
        out.extend_from_slice(kind);
        out.extend_from_slice(&(table.id as u32).to_le_bytes());
        if is_altered {
            out.extend_from_slice(&table.heap.to_le_bytes());
            out.extend_from_slice(&(lacked.len() as u32).to_le_bytes());
            out.extend_from_slice(lacked);
        }
        out.extend_from_slice(place.bytes());
        Some(out)
    };
    let at = index.key()?;
    let about = match index.holds {
        Holds::Vector(metric) => {
            let of = Vectors::of_index(table, at, metric)?;
            all(vectors::FORM, &of.kind(), of.place())?
        }
        Holds::Lexemes(config) => {
            let of = Lexemes::of(table, at, config)?;
            all(lexemes::FORM, &of.kind(), of.place())?
        }
        Holds::Ranked(config) => {
            let of = Texts::of(table, at, config)?;
            all(ranked::FORM, &of.kind(), of.place())?
        }
    };
    Some(about.into())
}

/// Reads four bytes as a number.
fn number(rest: &mut &[u8]) -> Option<u32> {
    let (n, after) = rest.split_first_chunk()?;
    *rest = after;
    Some(u32::from_le_bytes(*n))
}

/// The number of a table, the one that its rows are stored under, and the way to a column.
fn table_and_place(mut rest: &[u8], is_altered: bool) -> Option<((u32, u32), Place)> {
    let table = number(&mut rest)?;
    if !is_altered {
        return Some(((table, 0), Place::of_bytes(rest)));
    }
    let (heap, len) = (number(&mut rest)?, number(&mut rest)?);
    let (lacked, place) = rest.split_at_checked(len as usize)?;
    let lacked = Some(lacked).filter(|l| !l.is_empty());
    Some(((table, heap), Place::of_bytes(place).lacking(lacked)))
}

/// Reads what manifests say of the search indexes that SQL defines.
#[derive(Clone, Copy, Debug, Default)]
pub struct Definitions;

impl Meanings for Definitions {
    fn of(&self, (db, _): (u64, u64), about: &[u8]) -> Option<Meaning> {
        let (form, mut rest) = about.split_first()?;
        let is_altered = form & ALTERED != 0;
        let beside = match form & INCLUDES {
            0 => Included::default(),
            _ => Included::read(&mut rest)?,
        };
        let (table, definition, read): (_, _, Arc<Read>) = match form & !(ALTERED | INCLUDES) {
            vectors::FORM => {
                let (kind, rest) = rest.split_first_chunk()?;
                let (table, place) = table_and_place(rest, is_altered)?;
                let of = Vectors::of_kind(*kind, place)?;
                let definition = of.definition(&beside)?;
                let read = move |k: &[u8], r: Option<&[u8]>| of.read(k, r, &beside);
                (table, definition, Arc::new(read))
            }
            lexemes::FORM => {
                let (kind, rest) = rest.split_first_chunk()?;
                let (table, place) = table_and_place(rest, is_altered)?;
                let of = Lexemes::of_kind(*kind, place)?;
                let definition = of.definition(&beside)?;
                let read = move |k: &[u8], r: Option<&[u8]>| of.read(k, r, &beside);
                (table, definition, Arc::new(read))
            }
            ranked::FORM => {
                let (kind, rest) = rest.split_first_chunk()?;
                let (table, place) = table_and_place(rest, is_altered)?;
                let of = Texts::of_kind(*kind, place)?;
                let definition = of.definition(&beside)?;
                let read = move |k: &[u8], r: Option<&[u8]>| of.read(k, r, &beside);
                (table, definition, Arc::new(read))
            }
            _ => return None,
        };
        Some(Meaning {
            definition,
            range: rows_of(db, table),
            read,
        })
    }
}

#[cfg(test)]
mod tests;
