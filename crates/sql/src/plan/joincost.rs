//! What a join takes once it is known how many rows its sides have (OQ-120): reading a table whole costs
//! as much as the table is large, whatever its filter keeps, and a few of its rows are found by an index.
//! The executor chooses between the two as it runs ([`keyed`](super::keyed)); the order decides whether it can.
//! By guesses alone, joins are ordered by rows, and pairs by what filters may keep.

use super::estimate::{is_eq, rows_of};
use crate::feedback::{FEW, work};
use crate::ir::{ColId, Expr, Rel};

/// A join looks rows up for so many of its other side at most: the executor's batch.
const KEYS: f64 = pscale_exec::batch::BATCH_ROWS as f64;

/// It reads so many rows of its left side to see whether that has as few: 64 batches.
const LOOK: f64 = 64.0 * KEYS;

/// What a pair of rows takes that no equality joins.
const PAIR: f64 = 0.01;

/// So many pairs do no harm: a plan that is made for them may meet other constants, whose filters keep all.
const HARMLESS: f64 = 1024.0 * 1024.0;

/// How a relation's rows are reached.
#[derive(Debug, Default)]
pub(super) struct Way {
    /// The rows that are read when it is read whole.
    read: f64,
    /// The columns of each index, if it is a scan of a table, and whether it is unique.
    indexes: Vec<(Vec<ColId>, bool)>,
    /// The columns that its own conditions fix to one value.
    fixed: Vec<ColId>,
}

impl Way {
    pub(super) fn of(r: &Rel) -> Way {
        let mut way = Way::default();
        r.walk(&mut |r| {
            if let Rel::Scan { table, .. } = r {
                way.read += rows_of(table);
            }
        });
        way.down(r);
        way
    }

    fn down(&mut self, r: &Rel) {
        match r {
            Rel::Filter { input, pred } => {
                let mut one = |e: &Expr| {
                    if let Expr::Op { oid, args, .. } = e
                        && is_eq(*oid)
                        && let [Expr::Col { id, .. }, v] | [v, Expr::Col { id, .. }] = &args[..]
                        && v.is_constant()
                    {
                        self.fixed.push(*id);
                    }
                };
                match pred {
                    Expr::And(all) => all.iter().for_each(one),
                    e => one(e),
                }
                self.down(input);
            }
            Rel::Scan { table, cols } => {
                let primary = table.primary_key.iter().map(|k| (k, true));
                let all = primary.chain(table.indexes.iter().map(|i| (&i.columns, i.unique)));
                let ids = |(columns, one): (&Vec<usize>, bool)| {
                    (columns.iter().map(|c| cols[*c]).collect(), one)
                };
                self.indexes = all.map(ids).collect();
            }
            _ => {}
        }
    }

    /// Whether it is looked up as the left side of a join alone: a join does not wait for the end of a long
    /// left side to see if that has few rows, and asks a range of an index on its right side for keys only
    /// if the left has none that it could be asked for (`keyed`).
    pub(super) fn goes_left(&self, other: Option<&Way>) -> bool {
        self.is_range() || other.is_some_and(|w| w.read > LOOK)
    }

    /// Whether an index finds the rows that its own conditions fix a column of.
    fn is_range(&self) -> bool {
        let found = |(i, _): &(Vec<ColId>, bool)| i.first().is_some_and(|c| self.fixed.contains(c));
        self.indexes.iter().any(found)
    }

    /// Whether it has one row at most for each value of its columns `by`.
    pub(super) fn has_one(&self, by: &[ColId]) -> bool {
        let is_told = |c: &ColId| self.fixed.contains(c) || by.contains(c);
        let mut unique = self.indexes.iter().filter(|(_, one)| *one);
        unique.any(|(i, _)| i.iter().all(is_told))
    }

    /// How many values its column `col` has, if each is another: a unique index is on it.
    pub(super) fn values(&self, col: ColId) -> Option<f64> {
        let is_unique = |(i, one): &(Vec<ColId>, bool)| *one && i[..] == [col];
        self.indexes
            .iter()
            .any(is_unique)
            .then(|| self.read.max(1.0))
    }

    /// What it takes to read it alone, where `rows` pass its conditions.
    pub(super) fn alone(&self, rows: f64) -> f64 {
        let whole = work::SCANNED * self.read;
        match self.is_range() {
            true => whole.min(work::LOOKED_UP * rows),
            false => whole,
        }
    }

    /// What it takes to look up the rows that join `keys` rows of another side by its columns `by`, where
    /// `rows` pass its conditions and `given` pairs are joined, by conditions that keep `sel` of all pairs.
    pub(super) fn by_key(
        &self,
        by: &[ColId],
        (keys, rows): (f64, f64),
        (given, sel): (f64, f64),
    ) -> Option<f64> {
        if keys > KEYS {
            return None;
        }
        let kept = |(index, _): &(Vec<ColId>, bool)| {
            let is_told = |c: &&ColId| self.fixed.contains(c) || by.contains(c);
            let told: Vec<&ColId> = index.iter().take_while(is_told).collect();
            // What the index does not tell of the conditions is tested once a row is there.
            let all = told.iter().any(|c| self.fixed.contains(c));
            let kept = if all { 1.0 } else { rows / self.read.max(1.0) };
            told.iter().any(|c| by.contains(c)).then_some(kept)
        };
        let kept = self.indexes.iter().filter_map(kept).reduce(f64::max)?;
        let kept = kept.clamp(1e-9, 1.0);
        // Those that pass tell how many there are, unless these are too few.
        let found = match given >= FEW {
            _ if self.has_one(by) => keys,
            true => given / kept,
            false => rows / kept * keys * sel,
        };
        Some(work::LOOKED_UP * keys.max(found))
    }
}

/// What it takes to join `probed` rows to `built` by a hash, which gives `rows`.
pub(super) fn joined(probed: f64, built: f64, rows: f64) -> f64 {
    work::JOINED * (probed + 1.5 * built + rows)
}

/// The pairs that a join which nothing equates is to be priced by, where its sides have `rows`, and `most` pairs
/// if their filters keep all. A guess that is wrong would make too many.
pub(super) fn pairs(rows: (f64, f64), most: f64, counted: bool) -> f64 {
    match counted && most <= HARMLESS {
        true => rows.0 * rows.1,
        false => most,
    }
}

/// What it takes to look at so many `pairs` of rows that no equality joins, of which `rows` are given.
pub(super) fn paired(pairs: f64, rows: f64) -> f64 {
    PAIR * pairs + work::JOINED * rows
}

#[cfg(test)]
#[path = "joincost_tests.rs"]
mod tests;
