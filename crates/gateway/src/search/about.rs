//! What a manifest says of one search index: all that it takes to read the index's rows.

mod lexemes;
mod vectors;

use std::error::Error;
use std::sync::Arc;

use pscale_catalog::key;
use pscale_exec::row::Place;
use pscale_exec::types::Field;
use pscale_search::service::Read;
use pscale_search::{Meaning, Meanings};
use pscale_sql::search::{Holds, SearchIndex};
use pscale_store::KeyRange;

pub(crate) use lexemes::Lexemes;
pub(crate) use vectors::Vectors;

/// Why a row cannot be read.
type Unread = Box<dyn Error + Send + Sync>;

/// The rows of `table` of the database `db`.
pub(crate) fn rows_of(db: u64, table: u32) -> KeyRange {
    let of = |index| {
        let mut key = Vec::with_capacity(key::PREFIX);
        key::begin(&mut key, db, table, index);
        key
    };
    KeyRange {
        start: of(0),
        end: Some(of(1)),
    }
}

/// What there is to say of `index` of a table with the id `table` and these `columns`; none if it is over what
/// `CREATE INDEX` refuses. After what is indexed come the table in four bytes and the way to the column. The
/// method and its parameters are not there, since no index is other for them.
pub(super) fn write(table: u32, columns: &[Field], index: &SearchIndex) -> Option<Arc<[u8]>> {
    let all = |form: u8, kind: &[u8], place: &Place| {
        [&[form][..], kind, &table.to_le_bytes(), place.bytes()].concat()
    };
    let at = *index.columns.first()?;
    let about = match index.holds {
        Holds::Vector(metric) => {
            let of = Vectors::of_index(columns, at, metric)?;
            all(vectors::FORM, &of.kind(), of.place())
        }
        Holds::Lexemes(config) => {
            let of = Lexemes::of(columns, at, config)?;
            all(lexemes::FORM, &of.kind(), of.place())
        }
    };
    Some(about.into())
}

/// The number of a table and the way to a column.
fn table_and_place(rest: &[u8]) -> Option<(u32, Place)> {
    let (table, place) = rest.split_first_chunk()?;
    Some((u32::from_le_bytes(*table), Place::of_bytes(place)))
}

/// Reads what manifests say of the search indexes that SQL defines.
#[derive(Clone, Copy, Debug, Default)]
pub struct Definitions;

impl Meanings for Definitions {
    fn of(&self, (db, _): (u64, u64), about: &[u8]) -> Option<Meaning> {
        let (form, rest) = about.split_first()?;
        let (table, definition, read): (_, _, Arc<Read>) = match *form {
            vectors::FORM => {
                let (kind, rest) = rest.split_first_chunk()?;
                let (table, place) = table_and_place(rest)?;
                let of = Vectors::of_kind(*kind, place)?;
                (table, of.definition()?, Arc::new(move |k, r| of.read(k, r)))
            }
            lexemes::FORM => {
                let (kind, rest) = rest.split_first_chunk()?;
                let (table, place) = table_and_place(rest)?;
                let of = Lexemes::of_kind(*kind, place)?;
                (table, of.definition()?, Arc::new(move |k, r| of.read(k, r)))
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
