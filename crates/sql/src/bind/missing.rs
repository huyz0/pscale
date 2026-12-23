//! Errors for a name that does not resolve: `errorMissingRTE` and `errorMissingColumn`, with
//! Postgres's hints, its fuzzy column match included.

use super::expr::SYSTEM_COLUMNS;
use super::{Binder, Item};
use crate::error::{SqlError, SqlState};

/// `MAX_FUZZY_DISTANCE`: the furthest spelling a column hint offers.
const MAX_FUZZY_DISTANCE: usize = 3;

/// Levenshtein distance with unit costs, over characters.
fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    // ALLOC: one row of b's length + 1; names are at most 63 bytes.
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let up = row[j + 1];
            row[j + 1] = (diag + usize::from(ca != cb)).min(up + 1).min(row[j] + 1);
            diag = up;
        }
    }
    row[b.len()]
}

/// `FuzzyAttrMatchState`: the closest columns and the inaccessible exact ones.
struct Fuzzy<'i> {
    distance: usize,
    first: Option<(&'i Item, &'i str)>,
    second: Option<(&'i Item, &'i str)>,
    exact: Vec<(&'i Item, bool)>,
}

impl<'i> Fuzzy<'i> {
    /// `updateFuzzyAttrMatchState`.
    fn update(&mut self, penalty: usize, item: &'i Item, actual: &'i str, want: &str) {
        if penalty > self.distance || actual.is_empty() {
            return;
        }
        let d = levenshtein(actual, want);
        if d > want.len() / 2 {
            return;
        }
        let d = d + penalty;
        if d < self.distance {
            self.distance = d;
            self.first = Some((item, actual));
            self.second = None;
        } else if d == self.distance {
            if self.second.is_some() {
                self.first = None;
                self.second = None;
            } else if self.first.is_some() {
                self.second = Some((item, actual));
            }
        }
    }
}

fn name(i: &Item) -> &str {
    i.name.as_deref().unwrap_or_default()
}

impl Binder<'_> {
    /// Every range-table entry, innermost query level first, each level in the order its
    /// entries were added, with whether its name is visible here and whether a LATERAL could
    /// reach it.
    fn range_table(&self) -> Vec<(&Item, bool, bool)> {
        // A function in FROM reaches as far as LATERAL already.
        let active = self.clause == super::Clause::FromFunction;
        let mut out: Vec<(&Item, bool, bool)> = Vec::new();
        for s in self.scopes.iter().rev() {
            // A function in FROM sees those of the hidden that LATERAL reaches.
            let hidden = s.hidden.iter().map(|(i, lateral)| {
                let seen = active && *lateral;
                (i, seen && i.rel_visible, *lateral && !active)
            });
            let level = hidden.chain(s.items.iter().map(|i| (i, i.rel_visible, false)));
            for (i, visible, lateral) in level {
                let first = i.cols.first().map(|c| c.id);
                let seen = out
                    .iter()
                    .any(|(o, ..)| o.name == i.name && o.cols.first().map(|c| c.id) == first);
                if !seen {
                    out.push((i, visible, lateral));
                }
            }
        }
        out
    }

    /// `errorMissingColumn`.
    pub(super) fn missing_column(&self, rel: Option<&str>, col: &str, loc: i32) -> SqlError {
        let mut f = Fuzzy {
            distance: MAX_FUZZY_DISTANCE + 1,
            first: None,
            second: None,
            exact: Vec::new(),
        };
        // searchRangeTableForCol leaves joins out.
        for (item, _, lateral) in self.range_table().into_iter().filter(|(i, ..)| !i.join) {
            let penalty = rel.map_or(0, |r| {
                levenshtein(r, name(item)).min(MAX_FUZZY_DISTANCE + 1)
            });
            let mut exact = false;
            for c in &item.cols {
                exact |= *c.name == *col;
                f.update(penalty, item, &c.name, col);
            }
            if exact && penalty == 0 {
                f.exact.push((item, lateral));
            }
        }
        let message = match rel {
            Some(r) => format!("column {r}.{col} does not exist"),
            None => format!("column \"{col}\" does not exist"),
        };
        let e = self.err_at(SqlState::UNDEFINED_COLUMN, message, loc);
        match (f.exact.as_slice(), f.first, f.second) {
            ([_, _, ..], _, _) => {
                let e = e.with_detail(format!(
                    "There are columns named \"{col}\", but they are in tables that cannot be referenced from this part of the query."
                ));
                if rel.is_none() {
                    e.with_hint("Try using a table-qualified name.")
                } else {
                    e
                }
            }
            ([(item, lateral)], _, _) => {
                let e = e.with_detail(format!(
                    "There is a column named \"{col}\" in table \"{}\", but it cannot be referenced from this part of the query.",
                    name(item)
                ));
                if *lateral {
                    e.with_hint(
                        "To reference that column, you must mark this subquery with LATERAL.",
                    )
                } else if rel.is_none() && item.rel_visible && !item.cols_visible {
                    e.with_hint("To reference that column, you must use a table-qualified name.")
                } else {
                    e
                }
            }
            ([], Some((i, c)), None) => e.with_hint(format!(
                "Perhaps you meant to reference the column \"{}.{c}\".",
                name(i)
            )),
            ([], Some((i, c)), Some((j, d))) => e.with_hint(format!(
                "Perhaps you meant to reference the column \"{}.{c}\" or the column \"{}.{d}\".",
                name(i),
                name(j)
            )),
            _ => e,
        }
    }

    /// The error for a column reference nothing resolves: a LATERAL reference across a join
    /// that forbids it, a missing table (`errorMissingRTE`), or a missing column.
    pub(super) fn unresolved(
        &self,
        schema: Option<&str>,
        rel: Option<&str>,
        col: &str,
        loc: i32,
    ) -> SqlError {
        let blocked = |found: &dyn Fn(&super::Item) -> bool| {
            let items = self.scopes.iter().flat_map(|s| &s.blocked);
            items.into_iter().find(|(i, _)| found(i))
        };
        let named = |name: &str| blocked(&|i| i.rel_visible && i.name.as_deref() == Some(name));
        let blocked = match rel {
            Some(r) => named(r),
            // The item that is called so is meant only where no column is.
            None => blocked(&|i| i.cols_visible && i.cols.iter().any(|c| *c.name == *col))
                .or_else(|| named(col)),
        };
        let blocked = blocked.map(|(i, target)| {
            (
                i.name.as_deref().unwrap_or("unnamed_join").to_owned(),
                *target,
            )
        });
        if let Some((name, target)) = blocked {
            let e = self.err_at(
                SqlState::INVALID_COLUMN_REFERENCE,
                format!("invalid reference to FROM-clause entry for table \"{name}\""),
                loc,
            );
            return if target {
                e.with_hint(format!(
                    "There is an entry for table \"{name}\", but it cannot be referenced from this part of the query."
                ))
            } else {
                e.with_detail(
                    "The combining JOIN type must be INNER or LEFT for a LATERAL reference.",
                )
            };
        }
        match rel {
            Some(r) => {
                // errorMissingRTE: searchRangeTableForRel finds an entry by its name, visible
                // or not, or a table by its own name behind an alias.
                // A qualified table matches by its relation only in that schema (relid).
                let entry = self.range_table().into_iter().find(|(i, ..)| {
                    i.name.as_deref() == Some(r)
                        || (i.table.as_deref() == Some(r)
                            && schema.is_none_or(|s| i.table_schema.as_deref() == Some(s)))
                });
                match entry {
                    // A visible alias for the table named: the alias was meant.
                    Some((i, true, _)) if i.name.as_deref() != Some(r) => self
                        .err_at(
                            SqlState::UNDEFINED_TABLE,
                            format!("invalid reference to FROM-clause entry for table \"{r}\""),
                            loc,
                        )
                        .with_hint(format!(
                            "Perhaps you meant to reference the table alias \"{}\".",
                            i.name.as_deref().unwrap_or_default()
                        )),
                    Some((i, _, lateral)) => {
                        let e = self
                            .err_at(
                                SqlState::UNDEFINED_TABLE,
                                format!(
                                    "invalid reference to FROM-clause entry for table \"{r}\""
                                ),
                                loc,
                            )
                            .with_detail(format!(
                                "There is an entry for table \"{}\", but it cannot be referenced from this part of the query.",
                                i.name.as_deref().unwrap_or_default()
                            ));
                        // rte_visible_if_lateral: an earlier FROM item a LATERAL could see.
                        if lateral {
                            e.with_hint(
                                "To reference that table, you must mark this subquery with LATERAL.",
                            )
                        } else {
                            e
                        }
                    }
                    None => self.err_at(
                        SqlState::UNDEFINED_TABLE,
                        format!("missing FROM-clause entry for table \"{r}\""),
                        loc,
                    ),
                }
            }
            None => {
                let is_rel = self
                    .scopes
                    .iter()
                    .flat_map(|s| &s.items)
                    .any(|i| i.rel_visible && i.name.as_deref() == Some(col));
                if is_rel {
                    return SqlError::unsupported("whole-row references");
                }
                let has_table = self
                    .scopes
                    .iter()
                    .flat_map(|s| &s.items)
                    .any(|i| i.table.is_some());
                if has_table && SYSTEM_COLUMNS.contains(&col) {
                    return SqlError::unsupported("system columns");
                }
                self.missing_column(None, col, loc)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levenshtein_counts_insertions_deletions_and_substitutions() {
        assert_eq!(levenshtein("kitten", "sitting"), 3);
        assert_eq!(levenshtein("abc", ""), 3);
        assert_eq!(levenshtein("", "ab"), 2);
        assert_eq!(levenshtein("a", "ab"), 1);
        assert_eq!(levenshtein("xab", "ab"), 1);
        assert_eq!(levenshtein("ab", "a"), 1);
        assert_eq!(levenshtein("same", "same"), 0);
    }

    fn item(name: &str) -> Item {
        Item {
            name: Some(name.to_string()),
            table: None,
            schema: None,
            table_schema: None,
            cols: Vec::new(),
            rel_visible: true,
            scalar: false,
            cols_visible: true,
            join: false,
        }
    }

    fn fuzzy() -> Fuzzy<'static> {
        Fuzzy {
            distance: MAX_FUZZY_DISTANCE + 1,
            first: None,
            second: None,
            exact: Vec::new(),
        }
    }

    #[test]
    fn a_penalty_equal_to_the_best_distance_still_ties() {
        let (p, q) = (item("p"), item("q"));
        let mut f = fuzzy();
        f.update(0, &p, "abcd", "abce");
        assert_eq!(f.distance, 1);
        // An exact name behind a penalty of the best distance ties with it (Postgres returns
        // early only for a penalty above the distance).
        f.update(1, &q, "abce", "abce");
        assert_eq!(f.second.map(|(_, c)| c), Some("abce"));
        // An empty name is never offered, at any penalty.
        let mut g = fuzzy();
        g.update(0, &p, "", "");
        assert!(g.first.is_none());
        // A penalty past the distance is skipped even for an exact name.
        g.update(MAX_FUZZY_DISTANCE + 2, &p, "abce", "abce");
        assert!(g.first.is_none());
        // Only spellings within half the wanted name's length are offered.
        g.update(0, &p, "zzzz", "abce");
        assert!(g.first.is_none());
    }
}
