//! The rows with some words, by search indexes as the statement's view sees them.

use std::sync::Arc;
use std::time::Duration;

use pscale_exec::Result;
use pscale_exec::memory::Reservation;
use pscale_exec::ops::Sought;
use pscale_exec::plan::TableRef;
use pscale_exec::types::{Datum, TypeKind};
use pscale_search::IndexError;
use pscale_search::columns::{self, Condition};
use pscale_search::words::{self, Answer, Found, Most, Need, Query, Search, having, need};
use pscale_txn::Sought as Predicate;

use super::Reader;
use super::asked::{Asked, Hold, ROW, ask};
use super::keys::Keys;
use super::made::{Made, Making};
use crate::search::about::{self, Included, Lexemes};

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
/// Nor are more bytes that columns are compared with.
const COMPARED: usize = 16 << 10;

/// The rows that a search found.
pub(super) enum Rows {
    /// Their keys, whether each of them is found, and the memory that the keys take.
    Keys(Keys, bool, Reservation),
    /// They themselves: each is found.
    Made(Box<Made>),
}

/// The rows of `table` that one of `any` may find, and how many rows there are. If there is one of `any` and its
/// index has all that is `wanted`, a flag for each column, they are made of that. None if an index does not serve.
pub(super) fn matching(
    of: &Reader,
    table: &TableRef,
    any: &[Sought<'_>],
    wanted: Option<&[bool]>,
) -> Result<Option<(Rows, usize)>> {
    if of.group_of(table)?.is_some() {
        return Ok(None);
    }
    let mut held = Hold::of(&of.budget);
    let mut all = Found::default();
    let mut exact = true;
    let wanted = wanted.filter(|_| any.len() == 1 && of.may_leave_rows());
    for sought in any {
        match found(of, table, (sought, wanted), &mut held, &mut all)? {
            None => return Ok(None),
            Some(One::Keys(enough)) => exact &= enough,
            Some(One::Made(made)) => {
                let (making, rows) = *made;
                held.resize(rows.size())?;
                let made = Made::new(making, rows, held.into_inner());
                return Ok(Some((Rows::Made(Box::new(made)), all.of)));
            }
        }
    }
    held.resize(all.size())?;
    exact &= all.known;
    let keys = Keys::within(all.keys, all.at);
    Ok(Some((Rows::Keys(keys, exact, held.into_inner()), all.of)))
}

/// What the index of one search says.
enum One {
    /// The keys are found, and whether these are its rows if it knows their lexemes and what is asked of columns.
    Keys(bool),
    Made(Box<(Making, columns::Rows)>),
}

/// Adds to `into`, which `held` is for, those that `sought` may be after, or makes them as far as they are `wanted`.
/// None if the index does not serve.
fn found(
    of: &Reader,
    table: &TableRef,
    (sought, wanted): (&Sought<'_>, Option<&[bool]>),
    held: &mut Hold<'_>,
    into: &mut Found,
) -> Result<Option<One>> {
    let Sought {
        index,
        queries,
        beside,
    } = sought;
    let bytes = |q: &Datum| match q {
        Datum::Packed(TypeKind::Tsquery, q) => Some(q.clone()),
        _ => None,
    };
    let queries: Option<Vec<Box<[u8]>>> = queries.iter().map(bytes).collect();
    let lexemes = Lexemes::of(table, index.column, index.config);
    let included = Included::of(table, &index.included);
    let (Some(queries), Some(lexemes), Some(included)) = (queries, lexemes, included) else {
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
    // Here, and in the query over the index.
    let mut taken = Hold::of(&of.budget);
    if !taken.resize(2 * about::weight(beside))? {
        return Ok(None);
    }
    let (conditions, all_told) = included.conditions(&index.included, beside);
    let enough = enough && all_told;
    let included = Arc::new(included);
    let making = wanted.filter(|_| enough).and_then(|wanted| {
        let making = Making::of(table, (&included, &index.included), wanted)?;
        // By the keys alone they are made as well where these are in order.
        let is_new = !making.columns.is_empty() || !making.reads_keys();
        is_new.then_some(making)
    });
    let size: usize = queries.iter().map(|q| q.len()).sum();
    let compared: usize = conditions.iter().map(Condition::size).sum();
    let of_row = Arc::new((lexemes, included, conditions));
    let sought = Arc::clone(&of_row);
    let (all, short) = (queries.clone(), size <= SHORT && compared <= COMPARED);
    let is_made = index.config.is_some();
    let price = if is_made { PRICE_MADE } else { 1 };
    let sought = Predicate::new(size + compared, price, move |row| {
        let (lexemes, included, conditions) = &*sought;
        !short || included.may_hold(row, conditions) && lexemes.are_found(row, &all)
    });
    let (lexemes, included, conditions) = &*of_row;
    let range = about::rows_of(of.db, (table.id as u32, table.stored_under()?));
    let asked = Asked {
        range: &range,
        index: of.search_of(table, index.id)?,
        read: &|key, row| lexemes.read(key, row, included),
        row: if is_made { ROW + MADE } else { ROW },
        sought: Some(&sought),
    };
    let most = Most {
        share: if is_made { SHARE_MADE } else { SHARE },
        rows: MOST,
    };
    let search = Search {
        need: &need,
        beside: conditions,
        // Only a text can be one that no vector is made of.
        all_known: !is_made,
        most,
    };
    ask(of, &asked, held, |index, own, held| {
        let hold = |bytes| match of.stop.interrupt.get() {
            Some(_) => Err(IndexError::Stopped),
            None => held.take(bytes),
        };
        let to_make = making.as_ref().map(|m| words::Making {
            kinds: included.kinds(),
            columns: &m.columns,
            keys: m.reads_keys(),
        });
        let search = (&search, to_make);
        let answer = having(index, of.view.ts().as_u64(), search, own, hold, into)?;
        Ok(match (answer, making) {
            (Answer::Made(rows), Some(making)) => Some(One::Made(Box::new((making, rows)))),
            (Answer::Many, _) => None,
            _ => Some(One::Keys(enough)),
        })
    })
}
