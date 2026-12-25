//! The rows with some words, by search indexes as the statement's view sees them.

use std::sync::Arc;
use std::time::Duration;

use pscale_exec::Result;
use pscale_exec::memory::Reservation;
use pscale_exec::plan::{TableRef, WordsRef};
use pscale_exec::types::{Datum, TypeKind};
use pscale_search::words::{Found, Most, Need, Query, Search, having, need};
use pscale_txn::Sought;

use super::Reader;
use super::asked::{Asked, Hold, ROW, ask};
use super::keys::Keys;
use crate::search::about::{self, Lexemes};

/// Of the rows that the index has, one of this many is found at most, where a scan reads vectors that are
/// there already, and where it makes them.
const SHARE: usize = 3;
const SHARE_MADE: usize = 1;

/// The most rows that one search finds. Nothing ends a search under way, so it is to be short.
const MOST: usize = 200_000;

/// What it costs a scan to make the vector of a text, at the least.
const MADE: Duration = Duration::from_micros(2);

/// What it costs to make the vector of a text for each byte of it, where 1 is what it costs to look for a word in
/// a vector: it is parsed and its words are stemmed. So 4 KiB of text are read under the engine's lock at the most,
/// which takes 0.15 to 0.6 ms, by the language.
const PRICE_MADE: usize = 64;

/// Longer queries, together, are not looked at under the engine's lock.
const SHORT: usize = 1 << 10;

/// The keys of the rows of `table` that one of `any` may find, how many rows there are, and the memory that the
/// keys take; also whether each of these rows is found. None if an index does not serve.
pub(super) fn matching(
    of: &Reader,
    table: &TableRef,
    any: &[(&WordsRef, Vec<Datum>)],
) -> Result<Option<(Keys, usize, bool, Reservation)>> {
    if of.group_of(table)?.is_some() {
        return Ok(None);
    }
    let mut held = Hold::of(&of.budget);
    let mut all = Found::default();
    let mut exact = true;
    for (index, queries) in any {
        let Some(enough) = found(of, table, (index, queries), &mut held, &mut all)? else {
            return Ok(None);
        };
        exact &= enough;
    }
    held.resize(all.size())?;
    exact &= all.known;
    let keys = Keys::within(all.keys, all.at);
    Ok(Some((keys, all.of, exact, held.into_inner())))
}

/// Adds to `into`, which `held` is for, those that all of `queries` may find by `index`. Whether they do, if the
/// index knows their lexemes; none if it does not serve.
fn found(
    of: &Reader,
    table: &TableRef,
    (index, queries): (&WordsRef, &[Datum]),
    held: &mut Hold<'_>,
    into: &mut Found,
) -> Result<Option<bool>> {
    let bytes = |q: &Datum| match q {
        Datum::Packed(TypeKind::Tsquery, q) => Some(q.clone()),
        _ => None,
    };
    let queries: Option<Vec<Box<[u8]>>> = queries.iter().map(bytes).collect();
    let lexemes = Lexemes::of(table, index.column, index.config);
    let (Some(queries), Some(lexemes)) = (queries, lexemes) else {
        return Ok(None);
    };
    // One that a row without any of its words may match says nothing of which rows.
    let needs = queries.iter().map(|q| need(Query::new(q)));
    let (mut needs, enough): (Vec<_>, Vec<_>) = needs.flatten().unzip();
    let enough = enough.len() == queries.len() && enough.into_iter().all(|enough| enough);
    let need = match needs.len() {
        0 => return Ok(None),
        1 => needs.remove(0),
        _ => Need::All(needs, Vec::new()),
    };
    let lexemes = Arc::new(lexemes);
    let (sought, size) = (Arc::clone(&lexemes), queries.iter().map(|q| q.len()).sum());
    let (all, short) = (queries.clone(), size <= SHORT);
    let is_made = index.config.is_some();
    let price = if is_made { PRICE_MADE } else { 1 };
    let sought = Sought::new(size, price, move |row| {
        !short || sought.are_found(row, &all)
    });
    let range = about::rows_of(of.db, (table.id as u32, table.stored_under()?));
    let asked = Asked {
        range: &range,
        index: index.id,
        read: &|key, row| lexemes.read(key, row),
        row: if is_made { ROW + MADE } else { ROW },
        sought: Some(&sought),
    };
    let most = Most {
        share: if is_made { SHARE_MADE } else { SHARE },
        rows: MOST,
    };
    let search = Search {
        need: &need,
        // Only a text can be one that no vector is made of.
        all_known: !is_made,
        most,
    };
    ask(of, &asked, held, |index, own, held| {
        let hold = |bytes| held.take(bytes);
        let is_all = having(index, of.view.ts().as_u64(), &search, own, hold, into)?;
        Ok(is_all.then_some(enough))
    })
}
