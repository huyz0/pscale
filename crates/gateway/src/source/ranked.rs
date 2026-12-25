//! The rows whose texts rank best for some words, by a search index as the statement's view sees it, and how
//! many of its texts have each word.

use std::time::Duration;

use pscale_exec::Result;
use pscale_exec::memory::Reservation;
use pscale_exec::plan::{NearRef, TableRef};
use pscale_exec::scalar::search::{Configuration, config_oid};
use pscale_exec::types::Datum;
use pscale_search::ranked::{self, Asked as Words, Counts, Ranking};
use pscale_search::{IndexError, SearchIndex};

use super::Reader;
use super::asked::{Asked, HIT, Hold, Own, ROW, ask, hold_keys, longest};
use super::keys::Keys;
use crate::search::about::{self, Texts};

/// What it costs a scan to read a text's words, at the least.
const READ: Duration = Duration::from_micros(1);

/// The most rows that one search finds. Nothing ends a search under way, so it is to be short.
const MOST: usize = 20_000;
/// The most words in the phrases that one search looks for, for the same reason: a text may begin each phrase at
/// each word.
const PHRASES: usize = 32;
/// The most words of one search, and how often the texts may have them together, if they are few and if they are
/// more: to look at each takes up to 8 ns, and a statement that is to end is to do so in 100 ms.
const WORDS: usize = 1 << 10;
const FEW_WORDS: usize = 32;
const OFTEN: i64 = 12_000_000;
const OFTEN_OF_MANY: i64 = 8_000_000;
/// What a search holds for each word: the block that it is in, and what it ranks by.
const WORD: usize = 8 << 10;

/// What `search` finds in the index over `texts`. Every row counts for the answer, so none can be written
/// without changing it.
fn ask_of<T>(
    of: &Reader,
    (table, index, texts): (&TableRef, &NearRef, &Texts),
    held: &mut Hold<'_>,
    search: impl FnOnce(&SearchIndex, &mut Own<'_>) -> std::result::Result<Option<T>, IndexError>,
) -> Result<Option<T>> {
    let range = about::rows_of(of.db, (table.id as u32, table.stored_under()?));
    let asked = Asked {
        range: &range,
        index: index.id,
        read: &|key, row| texts.read(key, row),
        row: ROW + READ,
        sought: None,
    };
    ask(of, &asked, held, |index, own, _| search(index, own))
}

/// The texts of the column of `index`; none if it cannot serve.
fn texts(
    of: &Reader,
    (table, index): (&TableRef, &NearRef),
    by: Configuration,
) -> Result<Option<Texts>> {
    if of.group_of(table)?.is_some() {
        return Ok(None);
    }
    Ok(Texts::of(table, index.column, config_oid(by)))
}

/// How many texts have each of the words. None if the index does not serve.
pub(super) fn counts(
    of: &Reader,
    (table, index): (&TableRef, &NearRef),
    (by, words): (Configuration, &Words),
) -> Result<Option<Counts>> {
    if words.words().len() > WORDS {
        return Ok(None);
    }
    let Some(texts) = texts(of, (table, index), by)? else {
        return Ok(None);
    };
    let mut held = Hold::of(&of.budget);
    ask_of(of, (table, index, &texts), &mut held, |index, own| {
        ranked::counts(index, of.view.ts().as_u64(), words, own).map(Some)
    })
}

/// The keys of the `rows` rows of `table` that rank best by `ranking`, or of all that have something of
/// what it asks for if they are fewer, and the memory they take. None if the index does not serve.
pub(super) fn best(
    of: &Reader,
    (table, index): (&TableRef, &NearRef),
    (ranking, rows): (&Datum, usize),
) -> Result<Option<(Keys, Reservation)>> {
    let Some(ranking) = ranking.bytes().and_then(Ranking::of_bytes) else {
        return Ok(None);
    };
    let Some(texts) = texts(of, (table, index), ranking.configuration)? else {
        return Ok(None);
    };
    let phrases = ranking.asked.phrases().iter().map(|p| p.words().len());
    let in_phrases = phrases.filter(|words| *words > 1).sum();
    let words = ranking.asked.words().len();
    let often = ranking.counts.with.iter().sum();
    if rows > MOST || !is_short(words, in_phrases, often) {
        return Ok(None);
    }
    let mut held = Hold::of(&of.budget);
    if !held.resize(rows * (HIT + longest(table)) + words * WORD)? {
        return Ok(None);
    }
    let found = ask_of(of, (table, index, &texts), &mut held, |index, own| {
        ranked::best(index, of.view.ts().as_u64(), (&ranking, rows), own).map(Some)
    })?;
    match found {
        Some(keys) => hold_keys(keys, held),
        None => Ok(None),
    }
}

/// Whether a search for so many `words` ends soon, if so many are `in_phrases` and texts have them so `often` in all.
fn is_short(words: usize, in_phrases: usize, often: i64) -> bool {
    let most = if words <= FEW_WORDS {
        OFTEN
    } else {
        OFTEN_OF_MANY
    };
    in_phrases <= PHRASES && words <= WORDS && often <= most
}

#[cfg(test)]
mod tests {
    use super::is_short;

    #[test]
    fn a_search_is_short() {
        assert!(is_short(32, 0, 12_000_000) && !is_short(33, 0, 12_000_000));
        assert!(!is_short(1, 0, 12_000_001));
        assert!(is_short(1024, 0, 8_000_000) && !is_short(1024, 0, 8_000_001));
        assert!(is_short(1024, 0, 0) && !is_short(1025, 0, 0));
        assert!(is_short(32, 32, 0) && !is_short(2, 33, 0));
    }
}
