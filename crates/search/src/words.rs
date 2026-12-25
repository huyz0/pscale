//! The index over the lexemes of a text, for callers that do not know lucene-rust: which rows have some,
//! not how often or where.

use lucene_codecs::field_infos::{FieldInfo, IndexOptions};
use lucene_index::index_writer::{InvertedField, InvertedTerms};
pub use lucene_mvcc::Change;
use lucene_mvcc::{Document, Schema};
use lucene_search::query::{BooleanQuery, Clause, PrefixQuery, TermQuery};
pub use pscale_text::query::{Need, Query, need};

use crate::index::{IndexError, Result};
use crate::vectors::laid_over;
use crate::{Definition, SearchIndex};

/// The field that the lexemes are in, and its number.
const FIELD: &str = "words";
const NUMBER: i32 = 0;
/// What a row has whose lexemes are not known. No lexeme has or begins with it, as they are UTF-8.
const UNKNOWN: &[u8] = &[0xff];

/// What a row has for the index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Words<'a> {
    /// These lexemes, each once, in any order; without one no search finds it.
    Of(Vec<&'a [u8]>),
    /// Nobody can tell: every search finds it, and whoever reads the row then sees why.
    Unknown,
}

/// An index of the rows that have a lexeme, by lexeme.
pub fn definition() -> Result<Definition> {
    let field = FieldInfo::new(FIELD, NUMBER).with_index_options(IndexOptions::Docs);
    Ok(Definition::new(Schema::new(vec![
        field.with_omit_norms(true),
    ])?))
}

/// What becomes of the row with the key `key`: it has these words now, or is gone.
pub fn change(key: &[u8], words: Option<Words<'_>>) -> Change {
    let mut lexemes = match words {
        Some(Words::Of(lexemes)) => lexemes,
        Some(Words::Unknown) => vec![UNKNOWN],
        None => Vec::new(),
    };
    if lexemes.is_empty() {
        return Change::delete(key);
    }
    // The dictionary's order.
    lexemes.sort_unstable();
    let bytes = lexemes.iter().map(|l| l.len()).sum();
    let mut terms = InvertedTerms::with_capacity(lexemes.len(), bytes, 0);
    for lexeme in lexemes {
        terms.push::<&[u8]>(lexeme, 1, &[], &[], &[]);
    }
    let mut doc = Document::default();
    doc.inverted.push(InvertedField {
        field_number: NUMBER,
        terms,
        norm: None,
    });
    Change::upsert(key, doc)
}

/// How many rows a search may find.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Most {
    /// Not more than one of so many.
    pub share: usize,
    /// Nor more than so many.
    pub rows: usize,
}

/// The rows that searches found.
#[derive(Debug)]
pub struct Found {
    /// Their keys, in no order.
    pub keys: Vec<u8>,
    /// Where each key begins and ends.
    pub at: Vec<(u32, u32)>,
    /// How many rows the index has.
    pub of: usize,
    /// Whether it knew the lexemes of each.
    pub known: bool,
}

impl Default for Found {
    fn default() -> Self {
        Found {
            keys: Vec::new(),
            at: Vec::new(),
            of: 0,
            known: true,
        }
    }
}

impl Found {
    /// The bytes it takes.
    pub fn size(&self) -> usize {
        size(self.keys.capacity(), self.at.capacity())
    }

    fn add(&mut self, key: &[u8], hold: impl FnOnce(usize) -> Result<()>) -> Result<()> {
        let grown = |cap: usize, len: usize, least: usize| match len > cap {
            true => len.max(2 * cap).max(least),
            false => cap,
        };
        let end = self.keys.len() + key.len();
        let keys = grown(self.keys.capacity(), end, 1 << 10);
        let at = grown(self.at.capacity(), self.at.len() + 1, 1 << 5);
        if (keys, at) != (self.keys.capacity(), self.at.capacity()) {
            // For a moment there are both.
            hold(size(keys, at) + self.size())?;
            self.keys.reserve_exact(keys - self.keys.len());
            self.at.reserve_exact(at - self.at.len());
        }
        let place = |n| u32::try_from(n).map_err(|_| IndexError::Memory);
        self.at.push((place(self.keys.len())?, place(end)?));
        self.keys.extend_from_slice(key);
        Ok(())
    }
}

fn size(keys: usize, at: usize) -> usize {
    keys + at * size_of::<(u32, u32)>()
}

/// What a search is for.
#[derive(Clone, Copy, Debug)]
pub struct Search<'n> {
    /// What a row must have.
    pub need: &'n Need<'n>,
    /// Whether the index knows the lexemes of every row, so that nothing looks for others.
    pub all_known: bool,
    /// How many rows it may find.
    pub most: Most,
}

/// Puts into `found` the rows that `search` needs, or whose lexemes are not known, among those that `index` has at
/// the commit timestamp `ts` once what `own` gives is laid over them, as for [`crate::vectors::nearest`]. False if
/// that makes them more than its `most`: then only some are there. Before it takes memory it asks `hold` for the bytes that
/// it is to have in all, those of `found` included, and ends with its error.
pub fn having(
    index: &SearchIndex,
    ts: u64,
    search: &Search<'_>,
    mut own: impl FnMut() -> Result<Vec<Change>>,
    mut hold: impl FnMut(usize) -> Result<()>,
    found: &mut Found,
) -> Result<bool> {
    index.search(ts, |committed| {
        let seen = match laid_over(committed, &mut own)? {
            Ok(seen) => seen,
            Err(e) => return Ok(Err(e)),
        };
        found.of = found.of.max(seen.len());
        let most = search.most.rows.min(seen.len() / search.most.share.max(1));
        // Each prefix is gathered in a bit for each row, whether a snapshot sees that or not: these are a fifth of the
        // sealed ones at the most, or a merge is due.
        let sets = prefixes(search.need) * (seen.len() / 4);
        let unknown = (!search.all_known).then(|| TermQuery::new(FIELD, UNKNOWN).into());
        for (query, known) in [(unknown, false), (Some(clause(search.need)), true)] {
            let Some(query) = query else { continue };
            let query = BooleanQuery {
                filter: vec![query],
                ..BooleanQuery::default()
            };
            let left = most.saturating_sub(found.at.len());
            // The numbers of the rows, in a vector that doubles.
            let beside = sets + 3 * size_of::<u32>() * (left + 1);
            let mut held = hold(found.size() + beside);
            if held.is_err() {
                return Ok(held.map(|()| false));
            }
            let before = found.at.len();
            let all = seen.keys(&query, left, |key| {
                if held.is_ok() {
                    held = found.add(key, |bytes| hold(bytes + beside));
                }
            })?;
            if held.is_err() || !all {
                return Ok(held.map(|()| false));
            }
            found.known &= known || found.at.len() == before;
        }
        Ok(Ok(true))
    })?
}

/// How many prefixes `need` has.
fn prefixes(need: &Need<'_>) -> usize {
    let of = |needs: &[Need<'_>]| needs.iter().map(prefixes).sum::<usize>();
    match need {
        Need::Word(_) => 0,
        Need::Prefix(_) => 1,
        Need::All(needed, none) => of(needed) + of(none),
        Need::Any(any) => of(any),
    }
}

/// What finds the rows that have what `need` says.
fn clause(need: &Need<'_>) -> Clause {
    let all = |needs: &[Need<'_>]| needs.iter().map(clause).collect();
    let of = match need {
        Need::Word(word) => return TermQuery::new(FIELD, *word).into(),
        Need::Prefix(start) => return PrefixQuery::new(FIELD, *start).into(),
        Need::All(needed, none) => BooleanQuery {
            filter: all(needed),
            must_not: all(none),
            ..BooleanQuery::default()
        },
        Need::Any(any) => BooleanQuery {
            should: all(any),
            ..BooleanQuery::default()
        },
    };
    of.into()
}
