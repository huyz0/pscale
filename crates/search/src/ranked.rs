//! The index that ranks texts by BM25, for callers that do not know lucene-rust: which rows have which
//! lexemes, how often and where, and how long each text is.

use std::cell::Cell;
use std::sync::Arc;

use lucene_codecs::field_infos::{FieldInfo, IndexOptions};
use lucene_index::index_writer::{InvertedField, InvertedTerms};
use lucene_index::similarity::NormSimilarity;
pub use lucene_mvcc::Change;
use lucene_mvcc::{Document, Schema, Snapshot};
use lucene_search::query::{BooleanQuery, BoostQuery, Clause, PhraseQuery, TermQuery};
use lucene_search::similarities::{
    Bm25Similarity, CollectionStatistics, SimScorer, Similarity, TermStatistics,
};
use pscale_text::dictionary::{Configuration, Room};
use pscale_text::parser::Unwatched;
pub use pscale_text::ranking::{Asked, Counts, Phrase, Ranking, Weighing};
use pscale_text::ranking::{lexemes, norm};

use crate::columns::{self, Beside, Condition, Kind};
use crate::index::{IndexError, Refused, Result};
use crate::vectors::laid_over;
use crate::{Definition, SearchIndex};

/// The field that the lexemes are in, and its number.
const FIELD: &str = "text";
const NUMBER: i32 = 0;

/// An index of texts to be ranked, with columns of these kinds beside.
pub fn definition(beside: &[Kind]) -> Result<Definition> {
    let field = FieldInfo::new(FIELD, NUMBER);
    let field = field.with_index_options(IndexOptions::DocsAndFreqsAndPositions);
    let mut fields = vec![field];
    fields.extend(columns::fields(beside, NUMBER + 1));
    Ok(Definition::new(Schema::new(fields)?))
}

/// A lexeme where a text has it.
struct Word {
    /// Its first eight bytes, so that most comparisons need nothing else.
    head: u64,
    at: u32,
    len: u32,
    place: u32,
}

/// What one text has. It is used again for the next one.
#[derive(Default)]
struct Texts {
    room: Room,
    /// The lexemes, one after the other as they come.
    bytes: Vec<u8>,
    words: Vec<Word>,
}

/// If more bytes than this are held after a text, they are given back.
const KEPT: usize = 1 << 20;

/// What becomes of the row with the key `key`: it has this text now, or none, and these values in the columns
/// beside. One that is gone is [`Change::delete`].
pub fn change(
    key: &[u8],
    configuration: Configuration,
    text: Option<&str>,
    (kinds, values): Beside<'_>,
) -> Change {
    thread_local!(static SPARE: Cell<Texts> = Cell::default());
    let mut texts = SPARE.take();
    let field = text.and_then(|t| texts.read(configuration, t));
    if texts.bytes.capacity() + size_of::<Word>() * texts.words.capacity() <= KEPT {
        SPARE.set(texts);
    }
    // One without a lexeme no search finds, and it does not count.
    if field.is_none() && kinds.is_empty() {
        return Change::delete(key);
    }
    let mut doc = Document::default();
    doc.inverted.extend(field);
    Change::upsert(key, columns::add(doc, NUMBER + 1, kinds, values))
}

impl Texts {
    /// None for a text without a lexeme.
    fn read(&mut self, configuration: Configuration, text: &str) -> Option<InvertedField> {
        let Texts { room, bytes, words } = self;
        bytes.clear();
        words.clear();
        let Ok(()) = lexemes(configuration, text, room, Unwatched, |_, place, lexeme| {
            let lexeme = lexeme.as_bytes();
            words.push(Word {
                head: head(lexeme),
                at: bytes.len() as u32,
                len: lexeme.len() as u32,
                place,
            });
            bytes.extend_from_slice(lexeme);
            Ok(())
        });
        let length = u32::try_from(words.len()).unwrap_or(u32::MAX);
        let of = |w: &Word| &bytes[w.at as usize..][..w.len as usize];
        // The dictionary's order, and each lexeme's places.
        words.sort_unstable_by(|a, b| {
            let by_bytes = || of(a).cmp(of(b)).then(a.place.cmp(&b.place));
            a.head.cmp(&b.head).then_with(by_bytes)
        });
        let same = |a: &Word, b: &Word| a.head == b.head && of(a) == of(b);
        let mut terms = InvertedTerms::with_capacity(words.len(), bytes.len(), words.len());
        let mut places = Vec::new();
        for all in words.chunk_by(same) {
            places.clear();
            places.extend(all.iter().map(|w| w.place.cast_signed()));
            terms.push::<&[u8]>(of(&all[0]), places.len() as i32, &places, &[], &[]);
        }
        (length > 0).then(|| InvertedField {
            field_number: NUMBER,
            terms,
            norm: Some(norm(length).cast_signed().into()),
        })
    }
}

/// The first eight bytes of a lexeme, with zeros behind a shorter one.
fn head(lexeme: &[u8]) -> u64 {
    let mut first = [0; 8];
    let n = lexeme.len().min(8);
    first[..n].copy_from_slice(&lexeme[..n]);
    u64::from_be_bytes(first)
}

/// What `asked` is to be ranked by among the texts that `index` has at the commit timestamp `ts`, once what `own`
/// gives is laid over them, as for [`crate::vectors::nearest`]. Texts that are gone count until a merge drops
/// them.
pub fn counts(
    index: &SearchIndex,
    ts: u64,
    asked: &Asked,
    mut own: impl FnMut() -> Result<Vec<Change>>,
) -> Result<Counts> {
    index.search(ts, |committed| {
        let seen = match laid_over(committed, &mut own)? {
            Ok(seen) => seen,
            Err(e) => return Ok(Err(e)),
        };
        counted(&seen, asked).map(Ok)
    })?
}

fn counted(seen: &Snapshot, asked: &Asked) -> lucene_mvcc::Result<Counts> {
    let words: Vec<&[u8]> = asked.words().iter().map(|w| &**w).collect();
    let counts = seen.counts(FIELD, &words)?;
    Ok(Counts {
        texts: counts.docs,
        lexemes: counts.tokens,
        with: counts.with_term,
    })
}

/// The keys of the rows whose texts rank best among those that `beside` holds for, the best first, `most` of them or
/// all that have something of what `ranking` asks for. Of a row that lacks a long value here the row must tell. It ranks by the counts of `ranking`, whatever merges dropped since they were
/// taken. The rest is as for [`counts`].
pub fn best(
    index: &SearchIndex,
    ts: u64,
    (ranking, beside, most): (&Ranking, &[Condition], usize),
    mut own: impl FnMut() -> Result<Vec<Change>>,
) -> Result<Vec<Vec<u8>>> {
    let Weighing { k1, b } = ranking.by;
    let by = Bm25Similarity::new(k1, b, true).map_err(|_| IndexError::from(Refused::Invalid))?;
    let given = ByCounts { by, ranking };
    let query = BooleanQuery {
        should: ranking
            .asked
            .phrases()
            .iter()
            .map(|p| clause(&ranking.asked, p))
            .collect::<lucene_search::Result<_>>()
            .map_err(lucene_mvcc::Error::from)?,
        filter: columns::filter(beside),
        minimum_should_match: 1,
        ..BooleanQuery::default()
    };
    index.search(ts, |committed| {
        let seen = match laid_over(committed, &mut own)? {
            Ok(seen) => seen,
            Err(e) => return Ok(Err(e)),
        };
        if seen.is_empty() || query.should.is_empty() {
            return Ok(Ok(Vec::new()));
        }
        // By its own counts it is faster, by a third where most texts have the words.
        let is_own = counted(&seen, &ranking.asked)? == ranking.counts;
        let by: &dyn Similarity = if is_own { &by } else { &given };
        let hits = seen.search_with(&query, most.min(seen.len()), by)?;
        Ok(Ok(hits.into_iter().map(|h| h.key).collect()))
    })?
}

/// BM25 by the counts of a [`Ranking`] in place of the index's own: a merge drops texts that are gone, and what
/// ranks best by the counts after it need not by those that the statement goes by.
#[derive(Debug)]
struct ByCounts<'a> {
    by: Bm25Similarity,
    ranking: &'a Ranking,
}

impl NormSimilarity for ByCounts<'_> {}

impl Similarity for ByCounts<'_> {
    fn scorer(
        &self,
        field: &str,
        boost: f32,
        collection: &CollectionStatistics,
        terms: &[TermStatistics],
    ) -> Arc<dyn SimScorer> {
        let Ranking { asked, counts, .. } = self.ranking;
        let collection = CollectionStatistics {
            doc_count: counts.texts,
            sum_total_term_freq: counts.lexemes,
            ..*collection
        };
        let mut terms = terms.to_vec();
        for t in &mut terms {
            let at = asked
                .words()
                .iter()
                .position(|w| t.term.as_deref() == Some(&**w));
            if let Some(&with) = at.and_then(|at| counts.with.get(at)) {
                t.doc_freq = with;
            }
        }
        self.by.scorer(field, boost, &collection, &terms)
    }
}

/// What finds the texts with `phrase`.
fn clause(asked: &Asked, phrase: &Phrase) -> lucene_search::Result<Clause> {
    let word = |n: u32| asked.words()[n as usize].to_vec();
    let one: Clause = match phrase.words() {
        [(word_, _)] => TermQuery::new(FIELD, word(*word_)).into(),
        words => {
            let words = words.iter().map(|(n, far)| (word(*n), far.cast_signed()));
            PhraseQuery::with_positions(FIELD, words)?.into()
        }
    };
    Ok(match phrase.times() {
        1 => one,
        times => BoostQuery::new(one, times as f32).into(),
    })
}
