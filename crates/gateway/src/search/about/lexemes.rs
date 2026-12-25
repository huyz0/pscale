//! The lexemes of a column.

use pscale_exec::plan::TableRef;
use pscale_exec::row::Place;
use pscale_exec::scalar::search::{
    Configuration, Query, Vector, config, config_oid, finds, vector_of,
};
use pscale_exec::types::{Datum, TypeKind};
use pscale_search::Definition;
use pscale_search::words::{Change, Words, change, definition};
use pscale_sql::types::Oid;

use super::{Included, Unread, place};

/// The first byte: how the rest is laid out. The kind of the column and the configuration's number in four bytes, 0 for none, follow.
/// A configuration that comes to read texts in another way needs another first byte, so that its
/// indexes are made again.
pub(super) const FORM: u8 = 2;

/// The kinds of columns, by their number there.
const KINDS: [TypeKind; 4] = [
    TypeKind::Tsvector,
    TypeKind::Text,
    TypeKind::Json,
    TypeKind::Jsonb,
];

/// The lexemes of one column, as an index over them has them.
#[derive(Debug, PartialEq)]
pub(crate) struct Lexemes {
    kind: TypeKind,
    /// How a text or a document is read.
    config: Option<Configuration>,
    /// Where it is in a row.
    place: Place,
}

impl Lexemes {
    /// Those of the column `at` of `table`, as `to_tsvector` with `configuration` makes them if there is
    /// one; none if it cannot.
    pub(crate) fn of(table: &TableRef, at: usize, configuration: Option<Oid>) -> Option<Self> {
        let kind = match table.columns.get(at)?.ty.kind {
            TypeKind::Varchar | TypeKind::Bpchar => TypeKind::Text,
            kind => kind,
        };
        let place = place(table, at)?;
        let configuration = configuration.unwrap_or(0);
        Self::of_parts(KINDS.iter().position(|k| *k == kind)?, configuration, place)
    }

    /// Those that `kind`, as [`Lexemes::kind`] gave it, says are at `place`.
    pub(super) fn of_kind(kind: [u8; 5], place: Place) -> Option<Self> {
        let [kind, configuration @ ..] = kind;
        Self::of_parts(kind.into(), u32::from_le_bytes(configuration), place)
    }

    fn of_parts(kind: usize, configuration: u32, place: Place) -> Option<Self> {
        let kind = *KINDS.get(kind)?;
        let config = match configuration {
            0 => None,
            oid => Some(config(oid.into()).ok()?),
        };
        (config.is_none() == (kind == TypeKind::Tsvector)).then_some(Lexemes {
            kind,
            config,
            place,
        })
    }

    pub(super) fn kind(&self) -> [u8; 5] {
        let kind = KINDS.iter().position(|k| *k == self.kind);
        let [a, b, c, d] = self.config.map_or(0, config_oid).to_le_bytes();
        [kind.unwrap_or(KINDS.len()) as u8, a, b, c, d]
    }

    pub(super) fn place(&self) -> &Place {
        &self.place
    }

    pub(super) fn definition(&self, beside: &Included) -> Option<Definition> {
        definition(beside.kinds()).ok()
    }

    /// Whether each of `queries` finds the words of this row; also where that is an error.
    pub(crate) fn are_found(&self, row: &[u8], queries: &[Box<[u8]>]) -> bool {
        let Ok(value) = self.place.find(row) else {
            return true;
        };
        let Some(value) = value else {
            return false;
        };
        let made;
        let vector = match self.config {
            None => value,
            Some(config) => {
                made = vector_of(config, self.kind, value);
                match &made {
                    Ok(Datum::Packed(_, vector)) => vector,
                    _ => return true,
                }
            }
        };
        let Some(vector) = Vector::checked(vector) else {
            return true;
        };
        queries.iter().all(|q| finds(vector, Query::new(q)))
    }

    /// What the row under `key`, or that there is none, is to an index with these columns `beside`.
    pub(crate) fn read(
        &self,
        key: &[u8],
        row: Option<&[u8]>,
        beside: &Included,
    ) -> Result<Change, Unread> {
        let Some(row) = row else {
            return Ok(Change::delete(key));
        };
        let values = beside.values(row)?;
        let beside = (beside.kinds(), &values[..]);
        let Some(value) = self.place.find(row)? else {
            return Ok(change(key, Some(Words::Of(Vec::new())), beside));
        };
        let of = |vector: &[u8]| {
            let vector = Vector::checked(vector).ok_or("a damaged tsvector")?;
            let words = vector.iter().map(|(lexeme, _)| lexeme).collect();
            Ok(change(key, Some(Words::Of(words)), beside))
        };
        let Some(config) = self.config else {
            return of(value);
        };
        match vector_of(config, self.kind, value) {
            Ok(Datum::Packed(_, vector)) => of(&vector),
            // It has more than a vector can hold. A statement that reads the row fails for it, by the
            // index as without.
            _ => Ok(change(key, Some(Words::Unknown), beside)),
        }
    }
}
