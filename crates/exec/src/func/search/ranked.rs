//! What pg_textsearch adds to Postgres (OQ-93), under OIDs of pscale's own: `bm25query`, and beside it the
//! functions that a query with `<@>` is made of.

use std::cell::RefCell;

use pscale_text::ranking::{Found, Ranking};

use super::super::kernel::{Arg, Bool, Bytea, Float8, Int8, Out, Reader, Ret, Text, fixed};
use super::super::{Entry, Run, table};
use super::kit::Kit;
use super::{searches, utf8};
use crate::error::{ExecError, Result, SqlState};
use crate::func::kernel::Bm25Query;
use crate::memory::Reservation;
use crate::scalar::ranked::{words, write};

table! {
    9080 "to_bm25query" (words: Text) -> Bm25Query |out| = made(None, words, out);
    9081 "to_bm25query" (words: Text, index: Text) -> Bm25Query |out| = {
        made(Some(utf8(index)?), words, out)
    };
    9082 "bm25query_eq" (a: Bm25Query, b: Bm25Query) -> Bool = Ok((a == b).into());
    // The words of a query that is for this index.
    9085 "bm25_words" (query: Bm25Query, index: Text) -> Text |out| = {
        let words = words(utf8(query)?, utf8(index)?)?;
        out.spare(words.len())?.extend_from_slice(words.as_bytes());
        Ok(())
    };
}

pub(super) static READ: &[Entry] = searches! {
    // What a text gets by a ranking, as `PhysicalPlan::Ranking` gives it. The index is for the planner,
    // zero if there is none: which one may find the texts that get the most.
    9086 "bm25_score" (text: Text, by: Bytea, _index: Int8) -> fixed Float8 false |kit| = {
        kit.score(text, by)
    };
};

fn made(index: Option<&str>, words: &[u8], out: &mut Out<'_>) -> Result<()> {
    if index.is_some_and(|i| i.is_empty() || i.contains(':')) {
        let e = "the index of a bm25query must have a name without a colon";
        return Err(ExecError::new(SqlState::InvalidParameterValue, e));
    }
    let to = out.spare(index.map_or(0, str::len) + 1 + words.len())?;
    write(index, utf8(words)?, to);
    Ok(())
}

/// A ranking, and what was read of the last text by it.
#[derive(Default)]
pub(super) struct Ranked {
    bytes: Vec<u8>,
    by: Option<Ranking>,
    /// What these two take: it stays when the kit gives back the rest.
    held: Option<Reservation>,
    found: Found,
}

impl Ranked {
    /// Gives back what was read of a text, which the kit has counted.
    pub(super) fn tidy(&mut self) {
        self.found = Found::default();
    }
}

impl Kit<'_> {
    fn score(&mut self, text: &[u8], by: &[u8]) -> Result<f64> {
        let mut ranked = self.ranked.take().unwrap_or_default();
        let is = ranked.by.take_if(|_| ranked.bytes == by);
        let ranking = match is {
            Some(is) => is,
            None => {
                // Its words, and as much for how they are kept.
                if let Some(budget) = self.budget() {
                    let held = ranked.held.get_or_insert_with(|| budget.reservation());
                    held.resize(16 * by.len())?;
                }
                ranked.bytes.clear();
                ranked.bytes.extend_from_slice(by);
                Ranking::of_bytes(by).ok_or_else(|| {
                    ExecError::new(SqlState::DataCorrupted, "a ranking that is none")
                })?
            }
        };
        let of = (ranking.configuration, &ranking.asked);
        ranked.found.read(of, utf8(text)?, self.watch())?;
        let score = ranking.score(&ranked.found, self.watch())?;
        ranked.by = Some(ranking);
        self.ranked = Some(ranked);
        Ok(score)
    }
}

#[cfg(test)]
mod tests {
    use pscale_text::parser::Unwatched;
    use pscale_text::ranking::{Asked, Counts, Weighing};

    use super::*;
    use crate::memory::MemoryBudget;
    use crate::scalar::eval::Env;
    use crate::scalar::search::Configuration;

    /// Of many words it takes more than a row's reading may leave to the next.
    #[test]
    fn a_long_ranking_is_read_once_for_all_rows() {
        let words: Vec<String> = (0..5_000).map(|i| format!("w{i}")).collect();
        let simple = Configuration::Simple;
        let words = format!("{} \"w7 w7\"", words.join(" "));
        let Ok(asked) = Asked::read(simple, &words, Unwatched);
        let counts = Counts::new(asked.words().len());
        let ranking = Ranking::new(simple, Weighing::default(), asked, counts);
        let mut by = Vec::new();
        ranking.write(&mut by);
        let budget = MemoryBudget::new(64 << 20);
        let env = Env {
            budget: Some(&budget),
            ..Env::default()
        };
        let mut kit = Kit::new(&env);
        let first = kit.score(b"w7 w8", &by).unwrap();
        let held = budget.used();
        assert!(first < 0.0 && held > 256 << 10, "{first} {held}");
        // A long text takes more, which goes back.
        kit.score("w7 ".repeat(200_000).as_bytes(), &by).unwrap();
        assert!(budget.used() > held + (256 << 10));
        kit.tidy();
        let kept = kit.ranked.as_ref().unwrap();
        assert!(kept.by.is_some() && kept.bytes == by);
        assert_eq!(kit.score(b"w7 w8", &by).unwrap(), first);
        assert!(budget.used() < held + (64 << 10));
        drop(kit);
        assert_eq!(budget.used(), 0);
    }
}
