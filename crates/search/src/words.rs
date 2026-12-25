//! The index over the lexemes of a text, for callers that do not know lucene-rust: which rows have some,
//! not how often or where.

use lucene_codecs::field_infos::{FieldInfo, IndexOptions};
use lucene_index::index_writer::{InvertedField, InvertedTerms};
pub use lucene_mvcc::Change;
use lucene_mvcc::{Document, Schema, Snapshot};
use lucene_search::query::{BooleanQuery, Clause, PrefixQuery, TermQuery};
pub use pscale_text::query::{Need, Query, need};

use crate::columns::{self, Beside, Condition, Kind, Rows};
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

/// An index of the rows that have a lexeme, by lexeme, with columns of these kinds beside.
pub fn definition(beside: &[Kind]) -> Result<Definition> {
    let field = FieldInfo::new(FIELD, NUMBER).with_index_options(IndexOptions::Docs);
    let mut fields = vec![field.with_omit_norms(true)];
    fields.extend(columns::fields(beside, NUMBER + 1));
    Ok(Definition::new(Schema::new(fields)?))
}

/// What becomes of the row with the key `key`: it has these words now and these values in the columns beside, or is
/// gone.
pub fn change(key: &[u8], words: Option<Words<'_>>, (kinds, values): Beside<'_>) -> Change {
    let mut lexemes = match words {
        Some(Words::Of(lexemes)) => lexemes,
        Some(Words::Unknown) => vec![UNKNOWN],
        None => return Change::delete(key),
    };
    if lexemes.is_empty() && kinds.is_empty() {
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
    if !terms.is_empty() {
        doc.inverted.push(InvertedField {
            field_number: NUMBER,
            terms,
            norm: None,
        });
    }
    Change::upsert(key, columns::add(doc, NUMBER + 1, kinds, values))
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
    /// Whether it knew the lexemes of each, and the columns that it was asked about.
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
    /// And of the columns beside.
    pub beside: &'n [Condition],
    /// Whether the index knows the lexemes of every row, so that nothing looks for others.
    pub all_known: bool,
    /// How many rows it may find.
    pub most: Most,
}

/// What is made of the rows that a search finds, in place of their keys alone.
#[derive(Clone, Copy, Debug)]
pub struct Making<'a> {
    /// The kinds of the columns that the index has beside.
    pub kinds: &'a [Kind],
    /// Which of them are wanted.
    pub columns: &'a [usize],
    /// Whether the keys are too.
    pub keys: bool,
}

/// What a search came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Its rows, made as they were to be.
    Made(Rows),
    /// Their keys are found, as a row may have to tell of itself.
    Keys,
    /// They are more than its `most`.
    Many,
}

/// Puts into `found` the rows that `search` needs, or whose lexemes are not known, among those that `index` has at
/// the commit timestamp `ts` once what `own` gives is laid over them, as for [`crate::vectors::nearest`]. If that
/// makes them more than its `most`, only some are there. Before it takes memory it asks `hold` for the bytes that
/// it is to have in all, those of `found` included, and ends with its error.
///
/// With `making`, the rows are made of what the index has, however many they are, unless a row must tell of itself:
/// whether it is found, or what it has in a column. Then `hold` is asked after each thousand rows.
pub fn having(
    index: &SearchIndex,
    ts: u64,
    (search, making): (&Search<'_>, Option<Making<'_>>),
    mut own: impl FnMut() -> Result<Vec<Change>>,
    mut hold: impl FnMut(usize) -> Result<()>,
    found: &mut Found,
) -> Result<Answer> {
    index.search(ts, |committed| {
        let seen = match laid_over(committed, &mut own)? {
            Ok(seen) => seen,
            Err(e) => return Ok(Err(e)),
        };
        found.of = found.of.max(seen.len());
        if let Some(making) = making {
            match made(&seen, search, making, &mut hold)? {
                // The keys take less than the rows.
                Ok(None) | Err(IndexError::Memory) => {}
                made => return Ok(made.map(|rows| rows.map_or(Answer::Keys, Answer::Made))),
            }
        }
        let all = keys(&seen, search, hold, found)?;
        Ok(all.map(|all| if all { Answer::Keys } else { Answer::Many }))
    })?
}

/// [`having`] without `making`. Whether these are all.
fn keys(
    seen: &Snapshot,
    search: &Search<'_>,
    mut hold: impl FnMut(usize) -> Result<()>,
    found: &mut Found,
) -> lucene_mvcc::Result<Result<bool>> {
    let most = search.most.rows.min(seen.len() / search.most.share.max(1));
    // Each prefix is gathered in a bit for each row, whether a snapshot sees that or not: these are a fifth of the
    // sealed ones at the most, or a merge is due.
    let sets = prefixes(search.need) * (seen.len() / 4);
    let unknown = (!search.all_known).then(|| TermQuery::new(FIELD, UNKNOWN).into());
    let unsure = columns::unsure(search.beside);
    let need = || clause(search.need);
    for (of, unsure, none, known) in [
        (unknown, None, None, false),
        (unsure.is_some().then(need), unsure.clone(), None, false),
        (Some(need()), None, unsure, true),
    ] {
        let Some(of) = of else { continue };
        let mut filter = vec![of];
        filter.extend(unsure);
        filter.extend(columns::filter(search.beside));
        let query = BooleanQuery {
            filter,
            must_not: none.into_iter().collect(),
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
}

/// The rows that `search` needs as `making` wants them; none if a row must tell of itself.
fn made(
    seen: &Snapshot,
    search: &Search<'_>,
    making: Making<'_>,
    hold: &mut impl FnMut(usize) -> Result<()>,
) -> lucene_mvcc::Result<Result<Option<Rows>>> {
    let sets = prefixes(search.need) * (seen.len() / 4);
    if let Err(e) = hold(sets) {
        return Ok(Err(e));
    }
    let finding = |of: Clause| {
        let mut filter = columns::filter(search.beside);
        filter.push(of);
        BooleanQuery {
            filter,
            ..BooleanQuery::default()
        }
    };
    if !search.all_known
        && columns::count(seen, finding(TermQuery::new(FIELD, UNKNOWN).into()))? > 0
    {
        return Ok(Ok(None));
    }
    let query = finding(clause(search.need));
    if let Some(unsure) = columns::unsure(search.beside) {
        let mut unsure_of = query.clone();
        unsure_of.filter.push(unsure);
        if columns::count(seen, unsure_of)? > 0 {
            return Ok(Ok(None));
        }
    }
    columns::read(seen, query, making, |bytes| hold(sets + bytes))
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
